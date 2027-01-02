//! Blood (`.blood`) reader and Slime translator.
//!
//! Translates Blood `needs { ... }` to Slime `uses { ... }`, `fails { E }` to `Result<T, E>`,
//! `@overflow(wrap)` to explicit `.wrapping_*` calls, `@derive(Copy, std.SoA)` to typed SoA
//! storage structs, and flags non-automatic constructs (`handler`, `resume`, `unsafe`, `extern`,
//! `comptime`, `property`) honestly with structured diagnostics and `@slime-obligation` comments.

pub mod ast;
pub mod emit;
mod imports;
pub mod lex;
pub mod parse;

use crate::{PortError, PortModule, SourceLang};
use imports::{Exports, Module};
use std::path::PathBuf;

/// Translates one Blood source file into readable Slime source text.
pub fn translate(src: &str, path_label: &str, is_test_file: bool) -> Result<PortModule, PortError> {
    let module = parse_module(src, path_label, is_test_file)?;
    Ok(module.emit(&Exports::default(), &[]))
}

fn parse_module(src: &str, path_label: &str, is_test_file: bool) -> Result<Module, PortError> {
    let lexed = lex::tokenize(src).map_err(|(line, message)| PortError::Parse {
        lang: SourceLang::Blood,
        file: path_label.to_owned(),
        line,
        message,
    })?;
    let file = parse::parse(&lexed.tokens).map_err(|(line, message)| PortError::Parse {
        lang: SourceLang::Blood,
        file: path_label.to_owned(),
        line,
        message,
    })?;
    Ok(Module {
        path: PathBuf::from(path_label),
        file,
        comments: lexed.comments,
        capacity: src.len(),
        is_test_file,
    })
}

#[derive(Default)]
pub(crate) struct Package(Vec<Module>);

impl Package {
    pub(crate) fn push(&mut self, src: &str, label: &str, is_test: bool) -> Result<(), PortError> {
        self.0.push(parse_module(src, label, is_test)?);
        Ok(())
    }

    pub(crate) fn emit(
        mut self,
        source: &std::path::Path,
    ) -> Result<Vec<(PathBuf, PortModule)>, PortError> {
        let grants = std::fs::read_to_string(source.join("package.blood"))
            .ok()
            .and_then(|src| parse::scheduler_grants(&src))
            .unwrap_or_default();
        for module in &mut self.0 {
            module.file.scheduler_grant = grants;
        }
        // Linked callees can cross both file and namespace boundaries.
        if self.0.iter().any(|m| m.file.uses_workers) {
            for module in &mut self.0 {
                module.file.uses_workers = true;
            }
        }
        // Blood namespaces share all declarations, including private
        // records, methods, constants and helpers in separate source files.
        let mut groups = std::collections::BTreeMap::<_, Vec<_>>::new();
        for module in &self.0 {
            groups.entry(module.namespace()).or_default().push(module);
        }
        // A test-only child namespace can share its parent's generated
        // module. Respect separate namespaces when names would collide.
        let children: Vec<_> = groups
            .iter()
            .filter(|(path, files)| {
                path.len() > 1
                    && path.last().is_some_and(|s| s == "tests" || s.ends_with("_tests"))
                    && files.iter().all(|m| {
                        m.is_test_file
                            || m.file.items.iter().any(|i| matches!(i, ast::Item::Test(_)))
                    })
                    && groups.contains_key(&path[..path.len() - 1])
            })
            .map(|(path, _)| path.clone())
            .collect();
        for child in children {
            let parent = &child[..child.len() - 1];
            let Some(base) = groups.get(parent) else {
                continue;
            };
            let name = |item: &ast::Item| match item {
                ast::Item::Fn(f) => Some(f.name.clone()),
                ast::Item::Const(c) => Some(c.name.clone()),
                ast::Item::Enum(e) => Some(e.name.clone()),
                ast::Item::Struct(s) => Some(s.name.clone()),
                _ => None,
            };
            let existing: std::collections::BTreeSet<_> = base
                .iter()
                .flat_map(|m| m.file.items.iter())
                .filter_map(name)
                .collect();
            if groups[&child]
                .iter()
                .flat_map(|m| m.file.items.iter())
                .filter_map(name)
                .any(|n| existing.contains(&n))
            {
                continue;
            }
            if let Some(tests) = groups.remove(&child) {
                groups.entry(parent.to_vec()).or_default().extend(tests);
            }
        }
        for (ns, group) in &mut groups {
            group.sort_by_key(|m| {
                (
                    &m.namespace() != ns,
                    !m.file
                        .items
                        .iter()
                        .any(|item| matches!(item, ast::Item::Fn(f) if f.name == "main")),
                    m.is_test_file,
                    &m.path,
                )
            });
        }
        let exports = Exports::build(&groups)?;
        let mut output = Vec::new();
        for files in groups.into_values() {
            if let Some((source, siblings)) = files.split_first() {
                let module = source.emit(&exports, siblings);
                if let Some(problem) = module
                    .diagnostics
                    .iter()
                    .find(|d| d.code == "M_BLOOD_SCHEDULER")
                {
                    return Err(PortError::InvalidInput(format!(
                        "{}:{} {}",
                        source.path.display(),
                        problem.line,
                        problem.message
                    )));
                }
                output.push((source.path.clone(), module));
            }
        }
        Ok(output)
    }
}
