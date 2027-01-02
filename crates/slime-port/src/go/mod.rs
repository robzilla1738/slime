//! Go (`.go`) reader and Slime translator.
//!
//! Includes Go automatic semicolon insertion, `iota` constant evaluation, two's-complement
//! wrapping integer arithmetic, `(T, error)` -> `Result<T, str>`, `defer`, `TestXxx` conversion,
//! and honest diagnostics for goroutines, channels, interfaces, type switches, and `unsafe`.

pub mod ast;
pub mod emit;
pub mod lex;
pub mod parse;
mod strings;

use crate::{PortError, PortModule, SourceLang};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Translates one Go source file into readable Slime source text.
pub fn translate(src: &str, path_label: &str, is_test_file: bool) -> Result<PortModule, PortError> {
    let lexed = lex::tokenize(src).map_err(|(line, message)| PortError::Parse {
        lang: SourceLang::Go,
        file: path_label.to_owned(),
        line,
        message,
    })?;
    let file = parse::parse(&lexed.tokens).map_err(|(line, message)| PortError::Parse {
        lang: SourceLang::Go,
        file: path_label.to_owned(),
        line,
        message,
    })?;
    Ok(emit::emit_file(
        &file,
        lexed.comments,
        src.len(),
        path_label,
        is_test_file,
    ))
}

/// Every Go file in one directory and package shares a declaration scope.
/// Token offsets keep comments from different files in source order.
#[derive(Default)]
struct PackageFiles {
    imports: FileImports,
    file: ast::GoFile,
    comments: Vec<crate::SourceComment>,
    bytes: usize,
}

// File-local imports indexed by the first source line after offsetting.
type FileImports = BTreeMap<usize, BTreeMap<String, String>>;

#[derive(Default)]
pub(crate) struct Packages {
    groups: BTreeMap<PathBuf, PackageFiles>,
    lines: usize,
}

impl Packages {
    pub(crate) fn push(&mut self, dir: &Path, src: &str, label: &str) -> Result<(), PortError> {
        let error = |(line, message)| PortError::Parse {
            lang: SourceLang::Go,
            file: label.to_owned(),
            line,
            message,
        };
        let mut lexed = lex::tokenize(src).map_err(error)?;
        for token in &mut lexed.tokens {
            token.line += self.lines;
        }
        let parsed = parse::parse(&lexed.tokens)
            .map_err(|(line, msg)| error((line.saturating_sub(self.lines), msg)))?;
        // Go external tests use a separate namespace and can see only exports.
        let path = if label.ends_with("_test.go") && parsed.package.ends_with("_test") {
            dir.join(&parsed.package)
        } else {
            dir.to_owned()
        };
        let group = self.groups.entry(path).or_default();
        if !group.file.package.is_empty() && parsed.package != group.file.package {
            return Err(PortError::InvalidInput(format!(
                "distinct Go packages in the same source directory at {label}"
            )));
        }
        for comment in &mut lexed.comments {
            comment.line += self.lines;
        }
        group.imports.insert(self.lines + 1, BTreeMap::new());
        self.lines += src.lines().count() + 1;
        group.bytes += src.len();
        group.comments.extend(lexed.comments);
        group.file.package = parsed.package;
        group.file.imports.extend(parsed.imports);
        group.file.decls.extend(parsed.decls);
        Ok(())
    }

    pub(crate) fn emit(self, root: &Path) -> Vec<(PathBuf, PortModule)> {
        let manifest = std::fs::read_to_string(root.join("go.mod")).ok();
        let module = manifest.as_ref().and_then(|text| {
            text.lines().find_map(|line| {
                let mut words = line.split_whitespace();
                if words.next()? == "module" {
                    words.next()
                } else {
                    None
                }
            })
        });
        let paths: BTreeMap<_, _> = self
            .groups
            .iter()
            .map(|(dir, group)| {
                let suffix = dir.to_string_lossy().replace('\\', "/");
                let key = match module {
                    Some(m) if !suffix.is_empty() => format!("{m}/{suffix}"),
                    Some(m) => m.to_owned(),
                    None => String::new(),
                };
                (
                    key,
                    (group.file.package.clone(), crate::package::go_module(dir)),
                )
            })
            .collect();
        let mut pkg_sigs = BTreeMap::new();
        for (dir, group) in &self.groups {
            let suffix = dir.to_string_lossy().replace('\\', "/");
            let key = match module {
                Some(m) if !suffix.is_empty() => format!("{m}/{suffix}"),
                Some(m) => m.to_owned(),
                None => String::new(),
            };
            if !key.is_empty() {
                let raw_strings = group
                    .file
                    .imports
                    .iter()
                    .any(|(_, path, _)| path == "unicode/utf8");
                pkg_sigs.insert(key, emit::collect_sigs(&group.file, raw_strings));
            }
        }
        self.groups
            .into_iter()
            .map(|(dir, group)| {
                let mut imports = group.imports;
                let mut imported_sigs = BTreeMap::new();
                for (alias, path, line) in &group.file.imports {
                    if let Some((pkg, target)) = paths.get(path) {
                        let local = alias.as_ref().unwrap_or(pkg);
                        if let Some((_, scope)) = imports.range_mut(..=*line).next_back() {
                            scope.insert(local.clone(), target.clone());
                        }
                        if let Some(sigs) = pkg_sigs.get(path) {
                            imported_sigs.insert((*line, local.clone()), sigs.clone());
                        }
                    } else if let Some(sigs) = pkg_sigs.get(path) {
                        let leaf = path.rsplit('/').next().unwrap_or(path).to_owned();
                        let local = alias.as_ref().unwrap_or(&leaf);
                        imported_sigs.insert((*line, local.clone()), sigs.clone());
                    }
                }
                let module = emit::emit_linked_with_sigs(
                    &group.file,
                    group.comments,
                    group.bytes,
                    &dir.to_string_lossy(),
                    false,
                    imports,
                    imported_sigs,
                );
                (dir, module)
            })
            .collect()
    }
}
