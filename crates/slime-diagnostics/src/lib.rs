//! Source tracking, byte spans, diagnostics, and terminal/JSON renderers for Slime.
//!
//! This crate intentionally has zero external dependencies so frontend, analysis,
//! tooling, and CLI crates share one lightweight, auditable diagnostic model.

mod diagnostic;
mod render;
mod source;

pub use diagnostic::{
    Applicability, Diagnostic, DiagnosticBag, ErrorCode, Label, LabelStyle, Severity, Suggestion,
};
pub use render::{
    render_diagnostic_human, render_diagnostic_json, render_diagnostics_human,
    render_diagnostics_json, ColorMode, RenderConfig,
};
pub use source::{FileId, LineCol, SourceFile, SourceMap, Span};
