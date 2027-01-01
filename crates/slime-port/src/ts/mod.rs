//! TypeScript (`.ts`, `.mts`, `.cts`, `.tsx`) reader and Slime translator.
//!
//! Handles interfaces, type aliases (including discriminated unions -> Slime enums), classes,
//! enums, functions, arrow functions, template literals, `for..of`, `switch`, `===`/`!==`,
//! `test`/`it`/`assert` blocks, and typed arrays, while flagging `any`, `unknown`, `async`/`await`,
//! dynamic property access, regex literals, `try`/`catch`, and untyped throws honestly.

pub mod ast;
pub mod emit;
pub mod lex;
mod link;
pub(crate) use link::{text_dependency, Package};
pub mod parse;

use crate::{PortError, PortModule, SourceLang};

/// Translates one TypeScript source file into readable Slime source text.
pub fn translate(src: &str, path_label: &str, is_test_file: bool) -> Result<PortModule, PortError> {
    let (file, comments) = parse_file(src, path_label)?;
    Ok(emit::emit_file(
        &file,
        comments,
        src.len(),
        path_label,
        is_test_file,
    ))
}

fn parse_file(
    src: &str,
    path_label: &str,
) -> Result<(ast::TsFile, Vec<crate::SourceComment>), PortError> {
    let lexed = lex::tokenize(src).map_err(|(line, message)| PortError::Parse {
        lang: SourceLang::TypeScript,
        file: path_label.to_owned(),
        line,
        message,
    })?;
    let file = parse::parse(&lexed.tokens).map_err(|(line, message)| PortError::Parse {
        lang: SourceLang::TypeScript,
        file: path_label.to_owned(),
        line,
        message,
    })?;
    Ok((file, lexed.comments))
}
