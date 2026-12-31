//! Parser implementation modules split by language form.
//!
//! Each form lives in its own folder so syntax additions touch one form
//! module instead of a shared parser file.

pub(crate) mod item;
pub(crate) mod r#type;
pub(crate) mod pattern;
pub(crate) mod statement;
pub(crate) mod everyday;
pub(crate) mod expression;
pub mod cleanup;
pub mod contracts;
pub mod lanes;
pub mod targets;

#[allow(unused_imports)]
pub(crate) mod prelude {
    pub(crate) use crate::ast::*;
    pub(crate) use crate::parser::Parser;
    pub(crate) use crate::token::{Token, TokenKind, TriviaKind};
    pub(crate) use slime_diagnostics::{Diagnostic, DiagnosticBag, FileId, Span};
}
