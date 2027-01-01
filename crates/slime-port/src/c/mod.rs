//! C (`.c`, `.h`) reader and Slime translator.
//!
//! Handles C11 declarations, control flow, unsigned two's-complement wrapping arithmetic,
//! safe array/slice parameter patterns, simple `#define` constants, `assert(...)`, and
//! `test_*` functions, while flagging pointers/arithmetic, `union`, `goto`, `malloc`/`free`,
//! inline assembly, variadics, and complex preprocessor macros honestly with `@slime-obligation`.

pub mod ast;
pub mod emit;
pub mod lex;
pub mod parse;

use crate::{PortError, PortModule, SourceLang};

/// Translates one C source file into readable Slime source text.
pub fn translate(src: &str, path_label: &str, is_test_file: bool) -> Result<PortModule, PortError> {
    translate_unit(src, path_label, is_test_file).map(|(module, _)| module)
}

pub(crate) fn translate_unit(
    src: &str,
    path_label: &str,
    is_test_file: bool,
) -> Result<(PortModule, ast::CUnit), PortError> {
    let lexed = lex::tokenize(src).map_err(|(line, message)| PortError::Parse {
        lang: SourceLang::C,
        file: path_label.to_owned(),
        line,
        message,
    })?;
    let unit =
        parse::parse(&lexed.tokens, lexed.defines).map_err(|(line, message)| PortError::Parse {
            lang: SourceLang::C,
            file: path_label.to_owned(),
            line,
            message,
        })?;
    Ok((
        emit::emit_unit(&unit, lexed.comments, src.len(), path_label, is_test_file),
        unit,
    ))
}
