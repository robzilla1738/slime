//! Lexical analysis, AST, recursive-descent/Pratt parsing, and canonical formatting for Slime.
//!
//! Aligns with `docs/spec/01-grammar-and-types.md` (v0.1). All public entry points are
//! panic-free on arbitrary or malformed UTF-8 input and emit rich [`slime_diagnostics::Diagnostic`]
//! records.

use std::fmt;
use std::str::FromStr;

pub mod ast;
mod forms;
mod fmt_spec;
mod format;
mod incremental;
mod lexer;
mod parser;
pub mod token;

pub use fmt_spec::{FormatAlign, FormatRadix, FormatSpec};
pub use forms::cleanup;
pub use forms::contracts::{self, ContractClause, ContractKind};
pub use forms::lanes;
pub use forms::targets;

/// Language edition controlling backward-compatible syntax and diagnostic rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Edition {
    /// Slime 0.4 rules (default for existing manifests without `edition`).
    #[default]
    V04,
    /// Slime 0.5 rules (string interpolation enabled; no legacy `W0101` warning).
    V05,
}

impl Edition {
    /// Canonical manifest and CLI spelling (`"0.4"` or `"0.5"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::V04 => "0.4",
            Self::V05 => "0.5",
        }
    }

    /// Parses a canonical edition string (`"0.4"` or `"0.5"`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "0.4" => Ok(Self::V04),
            "0.5" => Ok(Self::V05),
            other => Err(format!(
                "unsupported edition `{other}` (expected `0.4` or `0.5`)"
            )),
        }
    }
}

impl fmt::Display for Edition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Edition {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

pub use format::{format_module, format_source, format_source_with_edition};
pub use incremental::{
    reparse_module, reparse_module_range, reparse_module_recovering, ReparseEdit,
};
pub use lexer::{lex, lex_with_edition, LexResult};
pub use parser::{parse, parse_ast_with_edition, parse_with_edition, AstResult, ParseResult};
