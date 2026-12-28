//! Source tracking, byte spans, diagnostics, and terminal/JSON renderers for Slime.
//!
//! This crate intentionally has zero external dependencies so frontend, analysis,
//! tooling, and CLI crates share one lightweight, auditable diagnostic model.

pub mod builtins;
mod diagnostic;
mod fix;
mod render;
mod source;

pub use diagnostic::{
    Applicability, ApplicabilityTier, Diagnostic, DiagnosticBag, ErrorCode, Label, LabelStyle,
    Severity, Suggestion,
};
pub use fix::{
    apply_non_overlapping_edits, levenshtein, nearest_match, synthesize_edition_05_brace_edits,
    synthesize_suggestions, FixContext,
};
pub use render::{
    render_diagnostic_human, render_diagnostic_json, render_diagnostics_human,
    render_diagnostics_json, ColorMode, RenderConfig,
};
pub use source::{FileId, LineCol, SourceFile, SourceMap, Span};
