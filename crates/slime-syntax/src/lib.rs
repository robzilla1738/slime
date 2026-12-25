//! Lexical analysis, AST, recursive-descent/Pratt parsing, and canonical formatting for Slime.
//!
//! Aligns with `docs/spec/01-grammar-and-types.md` (v0.1). All public entry points are
//! panic-free on arbitrary or malformed UTF-8 input and emit rich [`slime_diagnostics::Diagnostic`]
//! records.

pub mod ast;
mod format;
mod incremental;
mod lexer;
mod parser;
pub mod token;

pub use format::{format_module, format_source};
pub use incremental::{
    reparse_module, reparse_module_range, reparse_module_recovering, ReparseEdit,
};
pub use lexer::{lex, LexResult};
pub use parser::{parse, ParseResult};
