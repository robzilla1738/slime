use std::fmt;

/// Compact source span referencing a file and UTF-8 byte offsets `[start, end)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub file: u32,
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub const fn new(file: u32, start: u32, end: u32) -> Self {
        Self { file, start, end }
    }

    pub const fn synthetic() -> Self {
        Self {
            file: u32::MAX,
            start: 0,
            end: 0,
        }
    }

    pub const fn is_synthetic(self) -> bool {
        self.file == u32::MAX
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_synthetic() {
            write!(f, "<synthetic>")
        } else {
            write!(f, "file#{}:{}..{}", self.file, self.start, self.end)
        }
    }
}

/// Severity of a MIR static-analysis diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiagSeverity {
    Error,
    Warning,
}

/// Structured diagnostic produced by MIR verification and safety passes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirDiagnostic {
    pub code: &'static str,
    pub severity: DiagSeverity,
    pub message: String,
    pub span: Span,
    pub func: Option<String>,
    pub notes: Vec<String>,
    /// Related source locations retained until a source map is available.
    pub secondary: Vec<(Span, String)>,
}

impl MirDiagnostic {
    pub fn error(code: &'static str, message: impl Into<String>, span: Span) -> Self {
        Self {
            code,
            severity: DiagSeverity::Error,
            message: message.into(),
            span,
            func: None,
            notes: Vec::new(),
            secondary: Vec::new(),
        }
    }

    pub fn with_func(mut self, func: impl Into<String>) -> Self {
        self.func = Some(func.into());
        self
    }

    pub fn with_secondary(mut self, span: Span, label: impl Into<String>) -> Self {
        if !span.is_synthetic() {
            self.secondary.push((span, label.into()));
        }
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }
}

impl fmt::Display for MirDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            DiagSeverity::Error => "error",
            DiagSeverity::Warning => "warning",
        };
        write!(f, "{}[{}]: {}", sev, self.code, self.message)?;
        if let Some(ref func) = self.func {
            write!(f, " (in fn `{}`)", func)?;
        }
        write!(f, " at {}", self.span)?;
        for (span, label) in &self.secondary {
            write!(f, "\n  {label} at {span}")?;
        }
        for note in &self.notes {
            write!(f, "\n  note: {}", note)?;
        }
        Ok(())
    }
}
