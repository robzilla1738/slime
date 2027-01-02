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
mod state;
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
    pub caps: std::collections::BTreeSet<String>,
    pub referenced: std::collections::BTreeSet<String>,
}

pub(crate) struct Translation {
    unit: ast::CUnit,
    comments: Vec<crate::SourceComment>,
    len: usize,
    label: String,
    is_test: bool,
    imports: std::collections::BTreeMap<usize, String>,
    skip_fn_counts: std::collections::BTreeSet<usize>,
}

pub(crate) fn prepare(
    root: &std::path::Path,
    headers: &mut Headers,
    src: &str,
    path_label: &str,
    is_test_file: bool,
) -> Result<Translation, PortError> {
    let input = includes::expand(root, path_label, src)?;
    let (unit, comments) = parse_source(&input.source, path_label)?;
    let imports = headers.register(&unit, &input)?;
    // When a file `#include`s another `.c` translation unit (e.g. unity tests
    // including `../cJSON.c`), do not double-count that unit's functions here.
    let skip_fn_counts = unit
        .items
        .iter()
        .filter_map(|item| match item {
            ast::Item::Fn(f) if f.body.is_some() => input
                .header(f.line)
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("c"))
                .map(|_| f.line),
            _ => None,
        })
        .collect();
    Ok(Translation {
        unit,
        comments,
        len: input.source.len(),
        label: path_label.to_owned(),
        is_test: is_test_file,
        imports,
        skip_fn_counts,
    })
}

impl Translation {
    pub(crate) fn has_main(&self) -> bool {
        self.unit.has_main()
    }
}

impl ast::CUnit {
    pub(crate) fn has_main(&self) -> bool {
        self.items.iter().any(|item| {
            matches!(item,
            ast::Item::Fn(f) if f.name == "main" && f.body.is_some())
        })
    }
}

pub(crate) fn link(
    files: Vec<Translation>,
    opaque_addresses: bool,
) -> impl Iterator<Item = (PortModule, Link)> {
    let plans = state::analyze(
        &files
            .iter()
            .map(|f| (f.label.as_str(), &f.unit))
            .collect::<Vec<_>>(),
    );
    files.into_iter().zip(plans).map(move |(file, mut plan)| {
        plan.opaque_addresses = opaque_addresses;
        let (mut module, referenced) = emit::emit_linked(
            &file.unit,
            file.comments,
            file.len,
            &file.label,
            file.is_test,
            &file.imports,
            plan,
        );
        if !file.skip_fn_counts.is_empty() {
            module.functions.retain(|f| !file.skip_fn_counts.contains(&f.line));
        }
        let caps = module.capabilities.clone();
        (
            module,
            Link {
                unit: file.unit,
                caps,
                referenced,
            },
        )
    })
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
