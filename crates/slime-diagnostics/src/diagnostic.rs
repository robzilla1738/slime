//! Structured diagnostic model shared by lexer, parser, checker, MIR passes, and CLI.

use std::fmt;

use crate::source::{FileId, SourceMap, Span};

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

    /// Returns the canonical diagnostic rule category for editors and agents.
    #[inline]
    pub fn rule(&self) -> &'static str {
        diagnostic_rule(self.code)
    }

    /// Returns a deterministic root-cause key for grouping diagnostics that share one cause.
    pub fn cause_key(&self, sources: &SourceMap) -> String {
        let code = self.code.map_or("DIAG", ErrorCode::as_str);
        // Key by canonical rule rather than repeating `E0xxx` verbatim in JSON output.
        let rule = self.rule();
        let file_label = self
            .primary_span()
            .map(|sp| {
                sources
                    .get(sp.file)
                    .map(|f| f.name().to_owned())
                    .unwrap_or_else(|| format!("file#{}", sp.file.0))
            })
            .unwrap_or_else(|| "<unknown>".to_owned());

        // Same undefined symbol or missing capability repeated across sites shares one cause.
        if code == "E0211" {
            if let Some(sym) = first_backtick(&self.message) {
                return format!("{file_label}:{rule}:symbol:{sym}");
            }
        }
        if matches!(code, "E0315" | "E_MISSING_CAPABILITY") {
            if let Some(cap) = backtick_after(&self.message, "capability `") {
                if let Some(fn_name) = backtick_after(&self.message, "function `") {
                    return format!("{file_label}:{rule}:cap:{cap}:fn:{fn_name}");
                }
                if let Some(sugg) = self.suggestions.first() {
                    return format!("{file_label}:{rule}:cap:{cap}:fn_at:{}", sugg.span.start);
                }
                if let Some(sp) = self.primary_span() {
                    return format!("{file_label}:{rule}:cap:{cap}:at:{}", sp.start);
                }
                return format!("{file_label}:{rule}:cap:{cap}");
            }
        }
        // Ownership/exclusivity diagnostics often attach an origin secondary label.
        if let Some(secondary) = self.labels.iter().find(|l| l.style == LabelStyle::Secondary) {
            if matches!(
                code,
                "E0401" | "E0402" | "E0404" | "E0405" | "E0407" | "E0409" | "E0331"
            ) {
                return format!(
                    "{file_label}:{rule}:origin:{}:{}",
                    secondary.span.file.0, secondary.span.start
                );
            }
        }
        match self.primary_span() {
            Some(sp) => format!("{file_label}:{rule}:at:{}:{}", sp.start, sp.end),
            None => format!("{file_label}:{rule}:msg:{}", self.message),
        }
    }
}

/// Group of diagnostics sharing a single deterministic root-cause key.
#[derive(Clone, Debug)]
pub struct CauseGroup<'a> {
    /// Deterministic root-cause identifier.
    pub cause_key: String,
    /// Canonical rule family string.
    pub rule: &'static str,
    /// Representative error code, if present.
    pub code: Option<ErrorCode>,
    /// Primary (first-appearing) diagnostic for this cause.
    pub primary: &'a Diagnostic,
    /// Indices into the original diagnostic slice belonging to this group.
    pub indices: Vec<usize>,
}

/// Groups diagnostics sharing one root cause while preserving deterministic order.
pub fn group_diagnostics_by_cause<'a>(
    diagnostics: &'a [Diagnostic],
    sources: &SourceMap,
) -> Vec<CauseGroup<'a>> {
    let mut groups: Vec<CauseGroup<'a>> = Vec::new();
    let mut by_key = std::collections::BTreeMap::<String, usize>::new();
    for (idx, diag) in diagnostics.iter().enumerate() {
        let key = diag.cause_key(sources);
        if let Some(&gi) = by_key.get(&key) {
            groups[gi].indices.push(idx);
        } else {
            let gi = groups.len();
            by_key.insert(key.clone(), gi);
            groups.push(CauseGroup {
                cause_key: key,
                rule: diag.rule(),
                code: diag.code,
                primary: diag,
                indices: vec![idx],
            });
        }
    }
    groups
}

/// Maps a diagnostic code to its canonical rule identifier.
pub fn diagnostic_rule(code: Option<ErrorCode>) -> &'static str {
    let Some(code) = code.map(ErrorCode::as_str) else {
        return "general/diagnostic";
    };
    match code {
        "E0001" => "lexical/invalid-token",
        "E0002" => "lexical/unterminated-comment",
        "E0003" => "lexical/unterminated-string",
        "E0004" => "lexical/invalid-char",
        "E0005" | "E0006" => "lexical/invalid-number",
        "E0007" => "lexical/invalid-escape",
        "E0008" => "lexical/legacy-separator",
        c if c.starts_with("E00") => "lexical/syntax",
        "E0101" | "E0102" => "syntax/parse-error",
        "E0108" => "syntax/range-precedence",
        c if c.starts_with("E01") => "syntax/grammar",
        "E0200" | "E0203" | "E0204" | "E0205" | "E0206" | "E0207" | "E0208" | "E0209" | "E0215" => {
            "resolve/attribute"
        }
        "E0210" => "resolve/duplicate-or-visibility",
        "E0211" => "resolve/unknown-name",
        "E0218" => "targets/invalid-condition",
        "E0219" => "targets/condition-mismatch",
        c if c.starts_with("E02") => "resolve/name",
        "E0301" => "types/mismatch",
        "E0302" => "types/operator",
        "E0305" => "types/enum-variant",
        "E0306" | "E0307" => "types/struct-field",
        "E0308" | "E0309" => "types/call",
        "E0310" => "types/missing-method",
        "E0312" => "types/non-exhaustive-match",
        "E0315" | "E_MISSING_CAPABILITY" => "effects/missing-capability",
        "E0316" | "E0317" => "traits/coherence",
        "E0318" => "traits/missing-bound",
        "E0330" | "E0331" => "gpu/resource-binding",
        c if c.starts_with("E03") => "types/check",
        "E0401" | "E_LINEAR_COPY" | "E_COPY_INVALID" => "ownership/copy-linearity",
        "E0402" | "E_WORLD_INVALID" => "ownership/world",
        "E0403" => "ownership/iteration-mutation",
        "E0404" | "E_ALIAS_CONFLICT" => "ownership/exclusivity",
        "E0405" | "E_MUTABILITY" => "ownership/mutability",
        "E0406" => "ownership/call-site-mut",
        "E0407" | "E_USE_AFTER_MOVE" => "ownership/move",
        "E0408" => "ownership/recursive-value",
        "E0409" | "E_BORROW_ESCAPE" => "ownership/borrow-escape",
        c if c.starts_with("E04") => "ownership/check",
        "E0501" => "contract/refinement",
        "E0590" | "E_RELEASE_DEV_CAP" => "contract/release-capability",
        c if c.starts_with("E05") || (c.starts_with('E') && c.split('_').nth(1) == Some("GPU")) => "contract/gpu-budget",
        "E_ALLOC_IN_NO_ALLOC" | "E_INDIRECT_IN_NO_ALLOC" => "contract/no-alloc",
        "E_LINEAR_UNCONSUMED" => "ownership/linear-unconsumed",
        "E_MOVE_OUT_OF_BORROW" => "ownership/move-out-of-borrow",
        "E_USE_UNINIT" => "ownership/uninitialized",
        _ => "general/diagnostic",
    }
}

fn first_backtick(msg: &str) -> Option<&str> {
    let start = msg.find('`')? + 1;
    let end = msg[start..].find('`')? + start;
    Some(&msg[start..end])
}

fn backtick_after<'a>(msg: &'a str, marker: &str) -> Option<&'a str> {
    let start = msg.find(marker)? + marker.len();
    let end = msg[start..].find('`')? + start;
    Some(&msg[start..end])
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

    /// Retains only diagnostics matching `predicate`, preserving order.
    pub fn retain(&mut self, predicate: impl FnMut(&Diagnostic) -> bool) {
        self.items.retain(predicate);
    }
}

impl IntoIterator for DiagnosticBag {
    type Item = Diagnostic;
    type IntoIter = std::vec::IntoIter<Diagnostic>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}
