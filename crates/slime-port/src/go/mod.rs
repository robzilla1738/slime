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
