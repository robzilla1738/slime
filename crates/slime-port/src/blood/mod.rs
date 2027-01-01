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

    pub(crate) fn emit(self) -> Result<Vec<(PathBuf, PortModule)>, PortError> {
        let exports = Exports::build(&self.0)?;
        // Private names are shared by the files in a Blood namespace. Keep
        // internal tests in their implementation module without publishing
        // private helpers or changing where public imports resolve.
        let mut groups = std::collections::BTreeMap::<_, Vec<_>>::new();
        let mut output = Vec::new();
        for file in &self.0 {
            if let Some(ns) = &file.file.namespace {
                groups.entry(ns).or_default().push(file);
            } else {
                output.push((file.path.clone(), file.emit(&exports, &[])));
            }
        }
        for files in groups.into_values() {
            let (tests, sources): (Vec<_>, Vec<_>) = files.into_iter().partition(|m| {
                m.file.items.iter().any(|item| matches!(item, ast::Item::Test(_)))
                    && m.file.items.iter().all(|item| match item {
                        ast::Item::Test(_) => true,
                        ast::Item::Fn(f) => !f.is_pub,
                        ast::Item::Const(c) => !c.is_pub,
                        _ => false,
                    })
            });
            if let [source] = sources.as_slice() {
                output.push((source.path.clone(), source.emit(&exports, &tests)));
            } else {
                for file in sources.into_iter().chain(tests) {
                    output.push((file.path.clone(), file.emit(&exports, &[])));
                }
            }
        }
        Ok(output)
    }
}
