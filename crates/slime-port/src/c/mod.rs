//! C (`.c`, `.h`) reader and Slime translator.
//!
//! Handles C11 declarations, control flow, unsigned two's-complement wrapping arithmetic,
//! safe array/slice parameter patterns, simple `#define` constants, `assert(...)`, and
//! `test_*` functions, while flagging pointers/arithmetic, `union`, `goto`, `malloc`/`free`,
//! inline assembly, variadics, and complex preprocessor macros honestly with `@slime-obligation`.

pub mod ast;
pub mod emit;
mod headers;
mod includes;
pub mod lex;
pub(crate) use headers::Headers;
pub mod parse;

use crate::{PortError, PortModule, SourceLang};

/// Translates one C source file into readable Slime source text.
pub fn translate(src: &str, path_label: &str, is_test_file: bool) -> Result<PortModule, PortError> {
    let (unit, comments) = parse_source(src, path_label)?;
    Ok(emit::emit_unit(
        &unit,
        comments,
        src.len(),
        path_label,
        is_test_file,
    ))
}

pub(crate) struct Link {
    pub unit: ast::CUnit,
    pub referenced: std::collections::BTreeSet<String>,
}

pub(crate) fn translate_unit(
    root: &std::path::Path,
    headers: &mut Headers,
    src: &str,
    path_label: &str,
    is_test_file: bool,
) -> Result<(PortModule, Link), PortError> {
    let input = includes::expand(root, path_label, src)?;
    let (unit, comments) = parse_source(&input.source, path_label)?;
    let imports = headers.register(&unit, &input)?;
    let (module, referenced) = emit::emit_linked(
        &unit,
        comments,
        input.source.len(),
        path_label,
        is_test_file,
        &imports,
    );
    Ok((module, Link { unit, referenced }))
}

fn parse_source(
    src: &str,
    path_label: &str,
) -> Result<(ast::CUnit, Vec<crate::SourceComment>), PortError> {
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
    Ok((unit, lexed.comments))
}
