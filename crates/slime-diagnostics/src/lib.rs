//! Source tracking, byte spans, diagnostics, and terminal/JSON renderers for Slime.
//!
//! This crate intentionally has zero external dependencies so frontend, analysis,
//! tooling, and CLI crates share one lightweight, auditable diagnostic model.

pub mod builtins;
mod diagnostic;
pub mod explain;
mod fix;
mod render;
mod source;

pub use diagnostic::{
    diagnostic_rule, group_diagnostics_by_cause, Applicability, ApplicabilityTier, CauseGroup,
    Diagnostic, DiagnosticBag, ErrorCode, Label, LabelStyle, Severity, Suggestion,
};
pub use explain::{
    find_error_explanation, find_topic_explanation, render_error_catalog_list_json,
    render_error_explanation_json, render_explain_list_json, render_topic_explanation_json,
    ErrorExplanation, ExampleKind, TopicEntry, ERROR_CATALOG, TOPICS,
};
pub use fix::{
    apply_non_overlapping_edits, levenshtein, nearest_match, skip_non_code,
    synthesize_edition_05_brace_edits, synthesize_suggestions, FixContext,
};
pub use render::{
    render_diagnostic_human, render_diagnostic_json, render_diagnostics_grouped_json,
    render_diagnostics_human, render_diagnostics_json, render_span_json, ColorMode, RenderConfig,
};
pub use source::{FileId, LineCol, SourceFile, SourceMap, Span};
