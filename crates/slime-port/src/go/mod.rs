//! Go (`.go`) reader and Slime translator.
//!
//! Includes Go automatic semicolon insertion, `iota` constant evaluation, two's-complement
//! wrapping integer arithmetic, `(T, error)` -> `Result<T, str>`, `defer`, `TestXxx` conversion,
//! and honest diagnostics for goroutines, channels, interfaces, type switches, and `unsafe`.

pub mod ast;
pub mod emit;
pub mod lex;
pub mod parse;

use crate::{PortError, PortModule, SourceLang};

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
    Ok(emit::emit_file(&file, lexed.comments, src.len(), path_label, is_test_file))
}

/// Every Go file in one directory and package shares a declaration scope.
/// Token offsets keep comments from different files in source order.
#[derive(Default)]
pub(crate) struct PackageFiles {
    file: ast::GoFile,
    comments: Vec<crate::SourceComment>,
    lines: usize,
    bytes: usize,
}

impl PackageFiles {
    pub(crate) fn push(&mut self, src: &str, label: &str) -> Result<(), PortError> {
        let error = |(line, message)| PortError::Parse {
            lang: SourceLang::Go, file: label.to_owned(), line, message,
        };
        let mut lexed = lex::tokenize(src).map_err(error)?;
        for token in &mut lexed.tokens {
            token.line += self.lines;
        }
        let parsed = parse::parse(&lexed.tokens).map_err(|(line, msg)| error((line.saturating_sub(self.lines), msg)))?;
        if !self.file.package.is_empty() && parsed.package != self.file.package {
            return Err(PortError::InvalidInput(format!("distinct Go packages in the same source directory at {label}")));
        }
        for comment in &mut lexed.comments {
            comment.line += self.lines;
        }
        self.lines += src.lines().count() + 1;
        self.bytes += src.len();
        self.comments.extend(lexed.comments);
        self.file.package = parsed.package;
        self.file.imports.extend(parsed.imports);
        self.file.decls.extend(parsed.decls);
        Ok(())
    }

    pub(crate) fn emit(self, label: &str) -> PortModule {
        emit::emit_file(&self.file, self.comments, self.bytes, label, false)
    }
}
