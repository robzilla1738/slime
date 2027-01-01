//! Shared emission, comment tracking, diagnostics, and manifest helpers for all four readers.

use slime_migrate::keywords::{escape_ident, sanitize_pkg_name, MigrateDiag};
use slime_migrate::safety::SafetyObligation;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// Source comment preserved from the input file with 1-based start line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceComment {
    /// 1-based starting line in the original source.
    pub line: usize,
    /// True for doc comments (`///`, `//!`, `/**`).
    pub is_doc: bool,
    /// Original raw text stripped of trailing `\r`.
    pub text: String,
    /// True once emitted into the Slime output buffer.
    pub consumed: bool,
}

/// Per-function translation record used for exact coverage reporting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnPortRecord {
    /// Function or test name within the module.
    pub name: String,
    /// 1-based line number in the original source file.
    pub line: usize,
    /// True when this function is a test entrypoint.
    pub is_test: bool,
    /// True when translated with zero manual-review diagnostics.
    pub clean: bool,
    /// Unique diagnostic codes triggered inside this function.
    pub diag_codes: Vec<String>,
}

/// Shared emission buffer and diagnostic/obligation state reused across Blood, C, Go, and TypeScript.
pub struct PortEmitter {
    /// Output Slime source buffer.
    pub out: String,
    /// Current indentation depth (4 spaces per level).
    pub indent: usize,
    /// Captured source comments for lossless emission.
    pub comments: Vec<SourceComment>,
    /// Next comment index to inspect when flushing comments before a line.
    comment_cursor: usize,
    /// Number of comments actually written to `out`.
    pub comments_emitted: usize,
    /// Collected manual-review diagnostics.
    pub diagnostics: Vec<MigrateDiag>,
    /// Collected safety obligations (`@slime-obligation`).
    pub obligations: Vec<SafetyObligation>,
    /// True when any unsafe, extern, raw-pointer, or foreign-boundary construct was emitted.
    pub uses_trusted: bool,
    /// Active function nesting stack `(name, unique_diag_codes)`.
    fn_stack: Vec<(String, BTreeSet<String>)>,
    /// Completed per-function translation records.
    pub fn_records: Vec<FnPortRecord>,
    /// Running counter for unique obligation IDs.
    obligation_counter: usize,
    /// Capabilities referenced via Blood `needs` or inferred platform calls.
    pub capabilities: BTreeSet<String>,
    /// Count of functions converted from Blood `fails` (or Go `(T, error)` / TS throw) to `Result`.
    pub result_conversions: usize,
}

impl PortEmitter {
    /// Creates an emitter primed with captured source comments.
    pub fn new(comments: Vec<SourceComment>, capacity_hint: usize) -> Self {
        Self {
            out: String::with_capacity(capacity_hint),
            indent: 0,
            comments,
            comment_cursor: 0,
            comments_emitted: 0,
            diagnostics: Vec::new(),
            obligations: Vec::new(),
            uses_trusted: false,
            fn_stack: Vec::new(),
            fn_records: Vec::new(),
            obligation_counter: 0,
            capabilities: BTreeSet::new(),
            result_conversions: 0,
        }
    }

    /// Writes the current indentation prefix.
    pub fn push_indent(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
    }

    /// Returns the current indentation string.
    pub fn indent_str(&self) -> String {
        "    ".repeat(self.indent)
    }

    /// Writes an indented line followed by `\n`.
    pub fn writeln(&mut self, text: &str) {
        if !text.is_empty() {
            self.push_indent();
            self.out.push_str(text);
        }
        self.out.push('\n');
    }

    /// Emits all unconsumed comments starting at or before `max_line`.
    pub fn flush_comments_before(&mut self, max_line: usize) {
        while self.comment_cursor < self.comments.len() {
            let line = self.comments[self.comment_cursor].line;
            if line > max_line {
                break;
            }
            if !self.comments[self.comment_cursor].consumed {
                let text = self.comments[self.comment_cursor].text.clone();
                let is_doc = self.comments[self.comment_cursor].is_doc;
                self.comments[self.comment_cursor].consumed = true;
                self.emit_comment_text(&text, is_doc);
                self.comments_emitted += 1;
            }
            self.comment_cursor += 1;
        }
    }

    /// Emits any remaining unconsumed comments at end of file.
    pub fn flush_remaining_comments(&mut self) {
        self.flush_comments_before(usize::MAX);
    }

    fn emit_comment_text(&mut self, raw: &str, is_doc: bool) {
        let trimmed = raw.trim();
        if trimmed.starts_with("//") {
            self.writeln(trimmed);
            return;
        }
        if trimmed.starts_with("/*") {
            let inner = trimmed
                .strip_prefix("/*")
                .and_then(|s| s.strip_suffix("*/"))
                .unwrap_or(trimmed);
            let inner = inner.strip_prefix('*').unwrap_or(inner);
            let prefix = if is_doc { "/// " } else { "// " };
            let mut emitted_any = false;
            for line in inner.lines() {
                let clean = line.trim().trim_start_matches('*').trim();
                if clean.is_empty() && !emitted_any {
                    continue;
                }
                self.writeln(&format!("{prefix}{clean}"));
                emitted_any = true;
            }
            if !emitted_any {
                self.writeln(prefix.trim_end());
            }
            return;
        }
        self.writeln(&format!("// {trimmed}"));
    }

    /// Enters a function or test scope so subsequent diagnostics attribute accurately.
    pub fn enter_fn(&mut self, name: impl Into<String>) {
        self.fn_stack.push((name.into(), BTreeSet::new()));
    }

    /// Exits the active function scope and records its clean/dirty status.
    pub fn exit_fn(&mut self, line: usize, is_test: bool) {
        if let Some((name, codes)) = self.fn_stack.pop() {
            let clean = codes.is_empty();
            self.fn_records.push(FnPortRecord {
                name,
                line,
                is_test,
                clean,
                diag_codes: codes.into_iter().collect(),
            });
        }
    }

    /// Records a manual-review diagnostic and attributes it to the active function if any.
    pub fn diag(&mut self, code: &str, line: usize, message: impl Into<String>) {
        let item = self.fn_stack.last().map(|(n, _)| n.clone());
        if let Some((_, codes)) = self.fn_stack.last_mut() {
            codes.insert(code.to_owned());
        }
        self.diagnostics.push(MigrateDiag::new(
            code,
            line,
            item.as_deref(),
            message,
        ));
    }

    /// Records a safety obligation, marks `uses_trusted = true`, and emits its Slime comment.
    pub fn emit_obligation(
        &mut self,
        prefix: &str,
        kind: &str,
        line: usize,
        expr: &str,
        duty: &str,
    ) {
        self.obligation_counter += 1;
        self.uses_trusted = true;
        let owner = self
            .fn_stack
            .last()
            .map(|(n, _)| n.clone())
            .unwrap_or_else(|| "module".to_owned());
        let ob = SafetyObligation {
            id: format!("{prefix}_{}", self.obligation_counter),
            kind: kind.to_owned(),
            line,
            owner,
            expr: expr.to_owned(),
            duty: duty.to_owned(),
        };
        let comment = ob.to_slime_comment(&self.indent_str());
        self.out.push_str(&comment);
        self.obligations.push(ob);
    }

    /// Counts diagnostics by code across this module.
    pub fn diag_counts(&self) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for d in &self.diagnostics {
            *counts.entry(d.code.clone()).or_insert(0) += 1;
        }
        counts
    }
}

/// Escapes an identifier for Slime while preserving valid keywords-as-escaped-names.
pub fn safe_ident(raw: &str) -> String {
    if raw == "_" {
        return "_".to_owned();
    }
    let mut cleaned = String::with_capacity(raw.len());
    for (idx, ch) in raw.chars().enumerate() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            if idx == 0 && ch.is_ascii_digit() {
                cleaned.push('_');
            }
            cleaned.push(ch);
        } else {
            cleaned.push('_');
        }
    }
    if cleaned.is_empty() {
        return "_id".to_owned();
    }
    escape_ident(&cleaned)
}

/// Escapes arbitrary text into a valid Slime double-quoted string literal (no raw control bytes).
pub fn escape_slime_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("{{"),
            '}' => out.push_str("}}"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Escapes arbitrary text so it cannot terminate a `/* ... */` block comment.
pub fn sanitize_block_comment(s: &str) -> String {
    s.replace("/*", "/ *").replace("*/", "* /")
}

/// Maps a Blood capability path (e.g. `std.sys.Fs`) to its Slime capability name.
pub fn map_blood_capability(cap: &str) -> String {
    let leaf = cap.rsplit('.').next().unwrap_or(cap);
    match leaf {
        "Fs" | "Files" | "File" | "Disk" => "Fs".to_owned(),
        "Net" | "Socket" | "Http" | "Tcp" | "Udp" => "Net".to_owned(),
        "Clock" | "Time" | "Timer" => "Clock".to_owned(),
        "Stdio" | "Console" | "Term" => "Stdio".to_owned(),
        "Env" | "Args" => "Env".to_owned(),
        "Gpu" | "Render" => "Gpu".to_owned(),
        "Audio" | "Dsp" => "Audio".to_owned(),
        "Window" | "Display" | "Ui" => "Window".to_owned(),
        other => safe_ident(other),
    }
}

/// Renders a valid `slime.toml` manifest for a ported package.
pub fn render_slime_toml(
    name: &str,
    version: &str,
    has_main: bool,
    uses_trusted: bool,
    caps: &BTreeSet<String>,
) -> String {
    let pkg = sanitize_pkg_name(name);
    // Go modules and C projects often provide no version. Keep the report
    // unknown while giving the local-only Slime manifest a valid prerelease.
    let version = if version == "unknown" { "0.0.0-unversioned" } else { version };
    let mut out = format!(
        "[package]\nname = \"{pkg}\"\nversion = \"{version}\"\nedition = \"0.5\"\n"
    );
    if uses_trusted {
        out.push_str("trusted = true\n");
    }
    if !caps.is_empty() {
        let joined: Vec<String> = caps.iter().map(|c| format!("\"{c}\"")).collect();
        // Root permissions belong to the process invocation. Slime derives
        // requirements from uses clauses and rejects a package-level caps key.
        let _ = writeln!(out, "# Required capabilities: {}", joined.join(", "));
    }
    out.push('\n');
    if has_main {
        out.push_str(&format!(
            "[[bin]]\nname = \"{pkg}\"\npath = \"src/main.slime\"\n"
        ));
    } else {
        out.push_str("[lib]\npath = \"src/lib.slime\"\n");
    }
    out
}

/// Returns true if `line` is safe as a Slime integer literal suffix helper.
pub fn format_int_literal(val: i128, suffix: &str) -> String {
    if val < 0 {
        format!("({val}{suffix})")
    } else {
        format!("{val}{suffix}")
    }
}
