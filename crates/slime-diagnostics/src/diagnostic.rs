//! Structured diagnostic model shared by lexer, parser, checker, MIR passes, and CLI.

use std::fmt;

use crate::source::{FileId, Span};

/// Severity level of a diagnostic message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Fatal or recoverable compilation error that prevents successful output.
    Error,
    /// Non-fatal issue worth alerting the developer about.
    Warning,
    /// Supplemental context attached to a diagnostic.
    Note,
    /// Actionable guidance for fixing an issue.
    Help,
}

impl Severity {
    /// Lowercase canonical string label used in both human and JSON output.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Note => "note",
            Self::Help => "help",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Stable Slime diagnostic error code (e.g., `E0101`).
///
/// Code ranges:
/// - `E0001..=E0099`: lexical errors
/// - `E0100..=E0199`: syntax / parser errors
/// - `E0200..=E0299`: name resolution errors
/// - `E0300..=E0399`: type, trait, and effect errors
/// - `E0400..=E0499`: ownership, exclusivity, and table safety errors
/// - `E0500..=E0599`: `@no_alloc`, `@gpu`, and `@budget` contract errors
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ErrorCode(pub &'static str);

impl ErrorCode {
    /// Returns the raw code string (e.g. `"E0101"`).
    #[inline]
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// Visual emphasis for a source [`Label`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LabelStyle {
    /// Main cause of the diagnostic (rendered with `^` carets).
    Primary,
    /// Related context (rendered with `-` underlines).
    Secondary,
}

impl LabelStyle {
    /// Lowercase canonical string label.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Secondary => "secondary",
        }
    }
}

/// A labeled source span attached to a [`Diagnostic`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    /// Emphasis level for this label.
    pub style: LabelStyle,
    /// Byte span in a source file.
    pub span: Span,
    /// Optional explanatory text shown beside the underline.
    pub message: String,
}

impl Label {
    /// Creates a primary labeled span.
    pub fn primary(span: Span, message: impl Into<String>) -> Self {
        Self {
            style: LabelStyle::Primary,
            span,
            message: message.into(),
        }
    }

    /// Creates a secondary labeled span.
    pub fn secondary(span: Span, message: impl Into<String>) -> Self {
        Self {
            style: LabelStyle::Secondary,
            span,
            message: message.into(),
        }
    }
}

/// Coarse safety classification for automated fix tools (`slime fix`, LSP).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApplicabilityTier {
    /// Safe to apply automatically without human review.
    Safe,
    /// Likely helpful, but requires human review before applying.
    NeedsReview,
}

impl ApplicabilityTier {
    /// Lowercase canonical string label used in JSON output.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::NeedsReview => "needs-review",
        }
    }
}

/// Confidence level of an automated source [`Suggestion`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Applicability {
    /// Safe to apply automatically without human editing.
    MachineApplicable,
    /// Likely right, though the user should review it.
    MaybeIncorrect,
    /// Contains placeholder text the user must fill in.
    HasPlaceholders,
}

impl Applicability {
    /// Lowercase canonical string label.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MachineApplicable => "machine-applicable",
            Self::MaybeIncorrect => "maybe-incorrect",
            Self::HasPlaceholders => "has-placeholders",
        }
    }

    /// Coarse `Safe | NeedsReview` tier used by `slime fix` and LSP quick-fixes.
    #[inline]
    pub const fn tier(self) -> ApplicabilityTier {
        match self {
            Self::MachineApplicable => ApplicabilityTier::Safe,
            Self::MaybeIncorrect | Self::HasPlaceholders => ApplicabilityTier::NeedsReview,
        }
    }

    /// Returns `true` when this edit is safe to apply automatically.
    #[inline]
    pub const fn is_safe(self) -> bool {
        matches!(self, Self::MachineApplicable)
    }
}

/// A concrete text replacement suggested to fix a [`Diagnostic`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    /// Human-readable description of the change.
    pub message: String,
    /// Span to be replaced.
    pub span: Span,
    /// Replacement source text.
    pub replacement: String,
    /// Automated fix confidence.
    pub applicability: Applicability,
}

impl Suggestion {
    /// Creates a new suggestion.
    pub fn new(
        message: impl Into<String>,
        span: Span,
        replacement: impl Into<String>,
        applicability: Applicability,
    ) -> Self {
        Self {
            message: message.into(),
            span,
            replacement: replacement.into(),
            applicability,
        }
    }

    /// Creates a safe, machine-applicable suggestion.
    pub fn safe(
        message: impl Into<String>,
        span: Span,
        replacement: impl Into<String>,
    ) -> Self {
        Self::new(message, span, replacement, Applicability::MachineApplicable)
    }

    /// Creates a suggestion that should be reviewed by a developer.
    pub fn needs_review(
        message: impl Into<String>,
        span: Span,
        replacement: impl Into<String>,
    ) -> Self {
        Self::new(message, span, replacement, Applicability::MaybeIncorrect)
    }

    /// Returns the file containing this edit.
    #[inline]
    pub const fn file_id(&self) -> FileId {
        self.span.file
    }

    /// Returns the half-open byte range `[start, end)` to replace.
    #[inline]
    pub const fn byte_range(&self) -> std::ops::Range<usize> {
        (self.span.start as usize)..(self.span.end as usize)
    }

    /// Returns `true` when this suggestion is safe to apply automatically.
    #[inline]
    pub const fn is_safe(&self) -> bool {
        self.applicability.is_safe()
    }
}

/// A rich compiler diagnostic suitable for terminal rendering, JSON output, and LSP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Severity level.
    pub severity: Severity,
    /// Optional stable error/warning code (e.g., `E0101`).
    pub code: Option<ErrorCode>,
    /// Concise single-line summary message.
    pub message: String,
    /// Primary and secondary labeled source spans.
    pub labels: Vec<Label>,
    /// Additional explanatory notes.
    pub notes: Vec<String>,
    /// Actionable help hints.
    pub helps: Vec<String>,
    /// Structured replacement suggestions.
    pub suggestions: Vec<Suggestion>,
}

impl Diagnostic {
    /// Constructs a diagnostic with the given severity and message.
    pub fn new(severity: Severity, message: impl Into<String>) -> Self {
        Self {
            severity,
            code: None,
            message: message.into(),
            labels: Vec::new(),
            notes: Vec::new(),
            helps: Vec::new(),
            suggestions: Vec::new(),
        }
    }

    /// Constructs an error diagnostic.
    pub fn error(message: impl Into<String>) -> Self {
        Self::new(Severity::Error, message)
    }

    /// Constructs a warning diagnostic.
    pub fn warning(message: impl Into<String>) -> Self {
        Self::new(Severity::Warning, message)
    }

    /// Constructs a note diagnostic.
    pub fn note(message: impl Into<String>) -> Self {
        Self::new(Severity::Note, message)
    }

    /// Constructs a help diagnostic.
    pub fn help(message: impl Into<String>) -> Self {
        Self::new(Severity::Help, message)
    }

    /// Attaches a stable diagnostic code.
    pub fn with_code(mut self, code: &'static str) -> Self {
        self.code = Some(ErrorCode(code));
        self
    }

    /// Attaches a primary label.
    pub fn with_primary(mut self, span: Span, message: impl Into<String>) -> Self {
        self.labels.push(Label::primary(span, message));
        self
    }

    /// Attaches a secondary label.
    pub fn with_secondary(mut self, span: Span, message: impl Into<String>) -> Self {
        self.labels.push(Label::secondary(span, message));
        self
    }

    /// Appends a note line.
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Appends a help line.
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.helps.push(help.into());
        self
    }

    /// Appends a code-fix suggestion.
    pub fn with_suggestion(mut self, suggestion: Suggestion) -> Self {
        self.suggestions.push(suggestion);
        self
    }

    /// Appends multiple code-fix suggestions.
    pub fn with_suggestions(
        mut self,
        suggestions: impl IntoIterator<Item = Suggestion>,
    ) -> Self {
        self.suggestions.extend(suggestions);
        self
    }

    /// Returns `true` if at least one safe machine-applicable suggestion is attached.
    #[inline]
    pub fn has_safe_suggestion(&self) -> bool {
        self.suggestions.iter().any(Suggestion::is_safe)
    }

    /// Returns the first primary label's span, falling back to the first label if any.
    pub fn primary_span(&self) -> Option<Span> {
        self.labels
            .iter()
            .find(|l| l.style == LabelStyle::Primary)
            .or_else(|| self.labels.first())
            .map(|l| l.span)
    }

    /// Returns `true` if this diagnostic has [`Severity::Error`].
    #[inline]
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

/// Ordered collection of diagnostics emitted during a compiler phase.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiagnosticBag {
    items: Vec<Diagnostic>,
}

impl DiagnosticBag {
    /// Creates an empty diagnostic bag.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a diagnostic.
    pub fn push(&mut self, diagnostic: Diagnostic) {
        self.items.push(diagnostic);
    }

    /// Appends diagnostics from another iterator or bag.
    pub fn extend(&mut self, diagnostics: impl IntoIterator<Item = Diagnostic>) {
        self.items.extend(diagnostics);
    }

    /// Returns all collected diagnostics as a slice.
    #[inline]
    pub fn as_slice(&self) -> &[Diagnostic] {
        &self.items
    }

    /// Returns all collected diagnostics as a mutable slice.
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [Diagnostic] {
        &mut self.items
    }

    /// Consumes the bag and returns the underlying vector.
    pub fn into_vec(self) -> Vec<Diagnostic> {
        self.items
    }

    /// Returns `true` if at least one error-severity diagnostic was recorded.
    pub fn has_errors(&self) -> bool {
        self.items.iter().any(Diagnostic::is_error)
    }

    /// Returns the number of error-severity diagnostics.
    pub fn error_count(&self) -> usize {
        self.items.iter().filter(|d| d.is_error()).count()
    }

    /// Returns the number of warning-severity diagnostics.
    pub fn warning_count(&self) -> usize {
        self.items
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .count()
    }

    /// Returns the total number of diagnostics.
    #[inline]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` if no diagnostics were recorded.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

impl IntoIterator for DiagnosticBag {
    type Item = Diagnostic;
    type IntoIter = std::vec::IntoIter<Diagnostic>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}
