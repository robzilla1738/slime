//! Human-readable (rustc-style) and RFC 8259 JSON diagnostic renderers.

use std::fmt::Write as _;
use std::io::IsTerminal as _;

use crate::diagnostic::{Diagnostic, Label, LabelStyle, Severity, Suggestion};
use crate::source::{SourceFile, SourceMap, Span};

/// ANSI color mode for terminal rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColorMode {
    /// Emit ANSI escape codes when stdout/stderr appears to be a TTY.
    #[default]
    Auto,
    /// Always emit ANSI escape codes.
    Always,
    /// Never emit ANSI escape codes.
    Never,
}

impl ColorMode {
    fn enabled(self) -> bool {
        match self {
            Self::Always => true,
            Self::Never => false,
            Self::Auto => std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        }
    }
}

/// Configuration for [`render_diagnostic_human`] and [`render_diagnostics_human`].
#[derive(Clone, Copy, Debug)]
pub struct RenderConfig {
    /// ANSI color behavior.
    pub color: ColorMode,
    /// Spaces used when expanding tab characters in rendered source lines.
    pub tab_width: usize,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            color: ColorMode::Never,
            tab_width: 4,
        }
    }
}

struct Palette {
    enabled: bool,
}

impl Palette {
    fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    fn style(&self, code: &str, text: &str) -> String {
        if self.enabled {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    fn severity_header(&self, severity: Severity, text: &str) -> String {
        let code = match severity {
            Severity::Error => "1;31",
            Severity::Warning => "1;33",
            Severity::Note => "1;36",
            Severity::Help => "1;32",
        };
        self.style(code, text)
    }

    fn primary(&self, text: &str) -> String {
        self.style("1;31", text)
    }

    fn secondary(&self, text: &str) -> String {
        self.style("1;34", text)
    }

    fn gutter(&self, text: &str) -> String {
        self.style("1;34", text)
    }

    fn bold(&self, text: &str) -> String {
        self.style("1", text)
    }

    fn suggestion(&self, text: &str) -> String {
        self.style("1;32", text)
    }
}

/// Renders a single diagnostic in a rustc-quality human-readable format.
pub fn render_diagnostic_human(
    diag: &Diagnostic,
    sources: &SourceMap,
    config: RenderConfig,
) -> String {
    let pal = Palette::new(config.color.enabled());
    let tab_width = config.tab_width.max(1);
    let mut out = String::new();

    // Header: `error[E0101]: message`
    let header_tag = match diag.code {
        Some(code) => format!("{}[{}]", diag.severity, code),
        None => diag.severity.to_string(),
    };
    let _ = writeln!(
        out,
        "{}{}",
        pal.severity_header(diag.severity, &header_tag),
        pal.bold(&format!(": {}", diag.message))
    );

    // Compute gutter width across all labels and suggestions that resolve to files.
    let mut max_line = 1usize;
    for label in &diag.labels {
        if let Some((file, start, end)) = sources.locate(label.span) {
            max_line = max_line.max(start.line).max(end.line).min(file.line_count());
        }
    }
    for sugg in &diag.suggestions {
        if let Some((file, start, end)) = sources.locate(sugg.span) {
            max_line = max_line.max(start.line).max(end.line).min(file.line_count());
        }
    }
    let gutter_w = max_line.to_string().len();

    // Location line for the primary span (or first available label).
    if let Some(primary) = diag.primary_span() {
        if let Some((file, start, _)) = sources.locate(primary) {
            let _ = writeln!(
                out,
                "{:gutter_w$}{} {}:{}:{}",
                "",
                pal.gutter("-->"),
                file.name(),
                start.line,
                start.column
            );
        }
    }

    // Group labels by file while preserving order of first appearance.
    let mut file_order = Vec::new();
    for label in &diag.labels {
        if sources.get(label.span.file).is_some() && !file_order.contains(&label.span.file) {
            file_order.push(label.span.file);
        }
    }

    for (file_idx, file_id) in file_order.iter().enumerate() {
        let Some(file) = sources.get(*file_id) else {
            continue;
        };
        if file_idx > 0 {
            let _ = writeln!(out, "{:gutter_w$} {}", "", pal.gutter(":::"));
            let _ = writeln!(
                out,
                "{:gutter_w$}{} {}",
                "",
                pal.gutter("-->"),
                file.name()
            );
        }
        let _ = writeln!(out, "{:gutter_w$} {}", "", pal.gutter("|"));

        // Collect all rendered lines for this file sorted by line number.
        let mut labels_for_file: Vec<&Label> = diag
            .labels
            .iter()
            .filter(|l| l.span.file == *file_id)
            .collect();
        labels_for_file.sort_by_key(|l| (l.span.start, l.span.end));

        let mut prev_line: Option<usize> = None;
        for label in labels_for_file {
            render_label_snippet(
                &mut out,
                file,
                label,
                gutter_w,
                tab_width,
                &pal,
                &mut prev_line,
            );
        }
        let _ = writeln!(out, "{:gutter_w$} {}", "", pal.gutter("|"));
    }

    for note in &diag.notes {
        let _ = writeln!(
            out,
            "{:gutter_w$} {} {}: {}",
            "",
            pal.gutter("="),
            pal.bold("note"),
            note
        );
    }
    for help in &diag.helps {
        let _ = writeln!(
            out,
            "{:gutter_w$} {} {}: {}",
            "",
            pal.gutter("="),
            pal.bold("help"),
            help
        );
    }
    for sugg in &diag.suggestions {
        render_suggestion(&mut out, sources, sugg, gutter_w, tab_width, &pal);
    }

    out
}

fn render_label_snippet(
    out: &mut String,
    file: &SourceFile,
    label: &Label,
    gutter_w: usize,
    tab_width: usize,
    pal: &Palette,
    prev_line: &mut Option<usize>,
) {
    let start_lc = file.line_col(label.span.start);
    let end_offset = if label.span.is_empty() {
        label.span.start
    } else {
        label.span.end.saturating_sub(1).max(label.span.start)
    };
    let end_lc = file.line_col(end_offset);

    let marker_char = match label.style {
        LabelStyle::Primary => '^',
        LabelStyle::Secondary => '-',
    };
    let colorize = |s: &str| match label.style {
        LabelStyle::Primary => pal.primary(s),
        LabelStyle::Secondary => pal.secondary(s),
    };

    if start_lc.line == end_lc.line {
        if let Some(prev) = *prev_line {
            if start_lc.line > prev + 1 {
                let _ = writeln!(out, "{:gutter_w$} {}", "", pal.gutter("..."));
            }
        }
        let line_text = file.line_text(start_lc.line).unwrap_or("");
        let (expanded, col_map) = expand_tabs(line_text, tab_width);
        let line_num = format!("{:>gutter_w$}", start_lc.line);
        let _ = writeln!(out, "{} {} {}", pal.gutter(&line_num), pal.gutter("|"), expanded);

        let start_vis = visual_col(&col_map, start_lc.column.saturating_sub(1));
        let end_vis = if label.span.is_empty() {
            start_vis + 1
        } else {
            let exclusive_col = file.line_col(label.span.end).column.saturating_sub(1);
            let mapped = visual_col(&col_map, exclusive_col);
            mapped.max(start_vis + 1)
        };
        let underline_len = end_vis.saturating_sub(start_vis).max(1);
        let pad = " ".repeat(start_vis);
        let carets = marker_char.to_string().repeat(underline_len);
        if label.message.is_empty() {
            let _ = writeln!(out, "{:gutter_w$} {} {}{}", "", pal.gutter("|"), pad, colorize(&carets));
        } else {
            let _ = writeln!(
                out,
                "{:gutter_w$} {} {}{} {}",
                "",
                pal.gutter("|"),
                pad,
                colorize(&carets),
                colorize(&label.message)
            );
        }
        *prev_line = Some(start_lc.line);
    } else {
        // Multi-line span: show start line, optional ellipsis, and end line.
        if let Some(prev) = *prev_line {
            if start_lc.line > prev + 1 {
                let _ = writeln!(out, "{:gutter_w$} {}", "", pal.gutter("..."));
            }
        }
        let first_text = file.line_text(start_lc.line).unwrap_or("");
        let (first_exp, first_map) = expand_tabs(first_text, tab_width);
        let first_num = format!("{:>gutter_w$}", start_lc.line);
        let _ = writeln!(
            out,
            "{} {} {} {}",
            pal.gutter(&first_num),
            pal.gutter("|"),
            colorize("/"),
            first_exp
        );
        let start_vis = visual_col(&first_map, start_lc.column.saturating_sub(1));
        let _ = writeln!(
            out,
            "{:gutter_w$} {} {} {}{}",
            "",
            pal.gutter("|"),
            colorize("|"),
            " ".repeat(start_vis),
            colorize(&marker_char.to_string())
        );
        if end_lc.line > start_lc.line + 1 {
            let _ = writeln!(out, "{:gutter_w$} {} {}", "", pal.gutter("..."), colorize("|"));
        }
        let last_text = file.line_text(end_lc.line).unwrap_or("");
        let (last_exp, last_map) = expand_tabs(last_text, tab_width);
        let last_num = format!("{:>gutter_w$}", end_lc.line);
        let _ = writeln!(
            out,
            "{} {} {} {}",
            pal.gutter(&last_num),
            pal.gutter("|"),
            colorize("|"),
            last_exp
        );
        let end_exclusive_col = file.line_col(label.span.end).column.saturating_sub(1);
        let end_vis = visual_col(&last_map, end_exclusive_col).max(1);
        let bar = "_".repeat(end_vis);
        if label.message.is_empty() {
            let _ = writeln!(
                out,
                "{:gutter_w$} {} {}{}",
                "",
                pal.gutter("|"),
                colorize("|"),
                colorize(&format!("{bar}{marker_char}"))
            );
        } else {
            let _ = writeln!(
                out,
                "{:gutter_w$} {} {}{} {}",
                "",
                pal.gutter("|"),
                colorize("|"),
                colorize(&format!("{bar}{marker_char}")),
                colorize(&label.message)
            );
        }
        *prev_line = Some(end_lc.line);
    }
}

fn render_suggestion(
    out: &mut String,
    sources: &SourceMap,
    sugg: &Suggestion,
    gutter_w: usize,
    tab_width: usize,
    pal: &Palette,
) {
    let _ = writeln!(
        out,
        "{:gutter_w$} {} {}: {}",
        "",
        pal.gutter("="),
        pal.bold("help"),
        sugg.message
    );
    let Some((file, start_lc, _)) = sources.locate(sugg.span) else {
        return;
    };
    let line_text = file.line_text(start_lc.line).unwrap_or("");
    let (line_start, line_end) = file
        .line_byte_range(start_lc.line)
        .unwrap_or((0, line_text.len()));
    let rel_start = file
        .clamp_offset(sugg.span.start)
        .saturating_sub(line_start)
        .min(line_text.len());
    let rel_end = file
        .clamp_offset(sugg.span.end)
        .saturating_sub(line_start)
        .clamp(rel_start, line_text.len());
    let end_same_line = (sugg.span.end as usize) <= line_end;
    if !end_same_line {
        let _ = writeln!(
            out,
            "{:gutter_w$} {}   {}",
            "",
            pal.gutter("|"),
            pal.suggestion(&sugg.replacement)
        );
        return;
    }

    let prefix = line_text.get(..rel_start).unwrap_or("");
    let suffix = line_text.get(rel_end..).unwrap_or("");
    let replaced_line = format!("{prefix}{}{suffix}", sugg.replacement);
    let (expanded, col_map) = expand_tabs(&replaced_line, tab_width);
    let line_num = format!("{:>gutter_w$}", start_lc.line);
    let _ = writeln!(out, "{} {} {}", pal.gutter(&line_num), pal.gutter("|"), expanded);

    let start_chars = prefix.chars().count();
    let repl_chars = sugg.replacement.chars().count();
    let start_vis = visual_col(&col_map, start_chars);
    let end_vis = visual_col(&col_map, start_chars + repl_chars);
    let width = end_vis.saturating_sub(start_vis).max(1);
    let marker = "+".repeat(width);
    let _ = writeln!(
        out,
        "{:gutter_w$} {} {}{}",
        "",
        pal.gutter("|"),
        " ".repeat(start_vis),
        pal.suggestion(&marker)
    );
}

fn expand_tabs(line: &str, tab_width: usize) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(line.len());
    let mut col_map = Vec::with_capacity(line.chars().count() + 1);
    let mut col = 0usize;
    for ch in line.chars() {
        col_map.push(col);
        if ch == '\t' {
            let spaces = tab_width - (col % tab_width);
            for _ in 0..spaces {
                out.push(' ');
            }
            col += spaces;
        } else {
            out.push(ch);
            col += 1;
        }
    }
    col_map.push(col);
    (out, col_map)
}

fn visual_col(col_map: &[usize], char_idx: usize) -> usize {
    if let Some(&mapped) = col_map.get(char_idx) {
        mapped
    } else {
        let base = col_map.last().copied().unwrap_or(0);
        let extra = char_idx.saturating_sub(col_map.len().saturating_sub(1));
        base + extra
    }
}

/// Renders a slice of diagnostics separated by blank lines.
pub fn render_diagnostics_human(
    diagnostics: &[Diagnostic],
    sources: &SourceMap,
    config: RenderConfig,
) -> String {
    let mut out = String::new();
    for (idx, diag) in diagnostics.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&render_diagnostic_human(diag, sources, config));
    }
    out
}

/// Renders a single diagnostic as a strictly valid RFC 8259 JSON object.
pub fn render_diagnostic_json(diag: &Diagnostic, sources: &SourceMap) -> String {
    let mut out = String::new();
    write_diagnostic_json(&mut out, diag, sources);
    out
}

/// Renders a slice of diagnostics as a strictly valid RFC 8259 JSON array.
pub fn render_diagnostics_json(diagnostics: &[Diagnostic], sources: &SourceMap) -> String {
    let mut out = String::from("[");
    for (idx, diag) in diagnostics.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        write_diagnostic_json(&mut out, diag, sources);
    }
    out.push(']');
    out
}

/// Renders a single source span using the unified CLI/LSP/agent span schema.
pub fn render_span_json(span: Span, sources: &SourceMap) -> String {
    let mut out = String::new();
    write_span_json(&mut out, span, sources);
    out
}

/// Renders diagnostics grouped by shared root cause using unified schema v2.
pub fn render_diagnostics_grouped_json(
    diagnostics: &[Diagnostic],
    sources: &SourceMap,
    snapshot_digest: Option<&str>,
    next_step: Option<&str>,
) -> String {
    let groups = crate::diagnostic::group_diagnostics_by_cause(diagnostics, sources);
    let errors = diagnostics.iter().filter(|d| d.is_error()).count();
    let warnings = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Warning)
        .count();
    let mut out = String::from("{\"schema_version\":2,\"snapshot_digest\":");
    match snapshot_digest {
        Some(digest) => write_json_str(&mut out, digest),
        None => out.push_str("null"),
    }
    let _ = write!(
        out,
        ",\"ok\":{},\"diagnostic_count\":{},\"error_count\":{},\"warning_count\":{},\"cause_group_count\":{},\"next_step\":",
        errors == 0,
        diagnostics.len(),
        errors,
        warnings,
        groups.len()
    );
    match next_step {
        Some(step) => write_json_str(&mut out, step),
        None => out.push_str("null"),
    }
    out.push_str(",\"cause_groups\":[");
    for (gi, group) in groups.iter().enumerate() {
        if gi > 0 {
            out.push(',');
        }
        out.push('{');
        write_json_field_str(&mut out, "cause_key", &group.cause_key, false);
        out.push(',');
        write_json_field_str(&mut out, "rule", group.rule, false);
        out.push_str(",\"code\":");
        match group.code {
            Some(code) => write_json_str(&mut out, code.as_str()),
            None => out.push_str("null"),
        }
        out.push(',');
        write_json_field_str(&mut out, "primary_message", &group.primary.message, false);
        out.push_str(",\"primary_span\":");
        match group.primary.primary_span() {
            Some(span) => write_span_json(&mut out, span, sources),
            None => out.push_str("null"),
        }
        out.push_str(",\"diagnostic_indices\":[");
        for (ii, idx) in group.indices.iter().enumerate() {
            if ii > 0 {
                out.push(',');
            }
            let _ = write!(out, "{idx}");
        }
        out.push_str("],\"primary_fix\":");
        match group.primary.suggestions.first() {
            Some(sugg) => write_suggestion_json(&mut out, sugg, sources),
            None => out.push_str("null"),
        }
        out.push('}');
    }
    out.push_str("],\"diagnostics\":[");
    for (i, diag) in diagnostics.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_diagnostic_json(&mut out, diag, sources);
    }
    out.push_str("]}");
    out
}

fn write_diagnostic_json(out: &mut String, diag: &Diagnostic, sources: &SourceMap) {
    out.push_str("{\"schema_version\":1,");
    write_json_field_str(out, "severity", diag.severity.as_str(), false);
    out.push(',');
    out.push_str("\"code\":");
    match diag.code {
        Some(code) => write_json_str(out, code.as_str()),
        None => out.push_str("null"),
    }
    out.push(',');
    write_json_field_str(out, "rule", diag.rule(), false);
    out.push(',');
    write_json_field_str(out, "cause_key", &diag.cause_key(sources), false);
    out.push(',');
    write_json_field_str(out, "message", &diag.message, false);

    out.push_str(",\"primary_span\":");
    match diag.primary_span() {
        Some(span) => write_span_json(out, span, sources),
        None => out.push_str("null"),
    }

    out.push_str(",\"labels\":[");
    for (i, label) in diag.labels.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('{');
        write_json_field_str(out, "style", label.style.as_str(), false);
        out.push_str(",\"span\":");
        write_span_json(out, label.span, sources);
        out.push(',');
        write_json_field_str(out, "message", &label.message, false);
        out.push('}');
    }
    out.push(']');

    out.push_str(",\"notes\":[");
    for (i, note) in diag.notes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_json_str(out, note);
    }
    out.push(']');

    out.push_str(",\"helps\":[");
    for (i, help) in diag.helps.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_json_str(out, help);
    }
    out.push(']');

    out.push_str(",\"suggestions\":[");
    for (i, sugg) in diag.suggestions.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_suggestion_json(out, sugg, sources);
    }
    out.push_str("]}");
}

fn write_suggestion_json(out: &mut String, sugg: &Suggestion, sources: &SourceMap) {
    out.push('{');
    write_json_field_str(out, "message", &sugg.message, false);
    out.push_str(",\"file\":");
    match sources.get(sugg.span.file) {
        Some(file) => write_json_str(out, file.name()),
        None => out.push_str("null"),
    }
    let _ = write!(out, ",\"byte_range\":[{},{}]", sugg.span.start, sugg.span.end);
    out.push_str(",\"span\":");
    write_span_json(out, sugg.span, sources);
    out.push(',');
    write_json_field_str(out, "replacement", &sugg.replacement, false);
    out.push(',');
    write_json_field_str(out, "applicability", sugg.applicability.as_str(), false);
    out.push(',');
    write_json_field_str(out, "tier", sugg.applicability.tier().as_str(), false);
    let _ = write!(out, ",\"safe\":{}", sugg.is_safe());
    out.push('}');
}

fn write_span_json(out: &mut String, span: Span, sources: &SourceMap) {
    out.push('{');
    let _ = write!(out, "\"file_id\":{},", span.file.0);
    if let Some((file, start, end)) = sources.locate(span) {
        write_json_field_str(out, "file", file.name(), false);
        let _ = write!(
            out,
            ",\"start_byte\":{},\"end_byte\":{},\"start_line\":{},\"start_col\":{},\"end_line\":{},\"end_col\":{}",
            span.start, span.end, start.line, start.column, end.line, end.column
        );
    } else {
        let _ = write!(
            out,
            "\"file\":null,\"start_byte\":{},\"end_byte\":{},\"start_line\":null,\"start_col\":null,\"end_line\":null,\"end_col\":null",
            span.start, span.end
        );
    }
    out.push('}');
}

fn write_json_field_str(out: &mut String, key: &str, value: &str, leading_comma: bool) {
    if leading_comma {
        out.push(',');
    }
    write_json_str(out, key);
    out.push(':');
    write_json_str(out, value);
}

fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::Applicability;

    #[test]
    fn renders_human_rustc_style_diagnostic() {
        let mut sources = SourceMap::new();
        let src = "fn demo() {\n    let x = 1 + \"oops\"\n    let y = x\n}\n";
        let fid = sources.add_file("demo.slime", src);
        let lhs = Span::new(fid, 24, 25);
        let rhs = Span::new(fid, 28, 34);

        let diag = Diagnostic::error("cannot add `i32` and `String`")
            .with_code("E0301")
            .with_secondary(lhs, "type `i32`")
            .with_primary(rhs, "expected `i32`, found `String`")
            .with_note("Slime does not perform implicit type coercions")
            .with_help("parse the string or convert the integer explicitly")
            .with_suggestion(Suggestion::new(
                "use an integer literal",
                rhs,
                "2",
                Applicability::MaybeIncorrect,
            ));

        let rendered = render_diagnostic_human(&diag, &sources, RenderConfig::default());
        assert!(rendered.contains("error[E0301]: cannot add `i32` and `String`"));
        assert!(rendered.contains("--> demo.slime:2:17"));
        assert!(rendered.contains("let x = 1 + \"oops\""));
        assert!(rendered.contains("^^^^^^ expected `i32`, found `String`"));
        assert!(rendered.contains("note: Slime does not perform implicit type coercions"));
        assert!(rendered.contains("let x = 1 + 2"));
    }

    #[test]
    fn renders_multiline_and_eof_spans_safely() {
        let mut sources = SourceMap::new();
        let src = "fn bad() {\n    let x = 1\n    let y = 2\n";
        let fid = sources.add_file("multi.slime", src);
        let diag = Diagnostic::error("unclosed block")
            .with_code("E0102")
            .with_primary(Span::new(fid, 9, src.len() as u32), "block opened here");
        let rendered = render_diagnostic_human(&diag, &sources, RenderConfig::default());
        assert!(rendered.contains("error[E0102]: unclosed block"));
        assert!(rendered.contains("/"));

        let eof_diag = Diagnostic::error("unexpected end of file")
            .with_primary(Span::new(fid, src.len() as u32 + 50, src.len() as u32 + 60), "here");
        let eof_rendered = render_diagnostic_human(&eof_diag, &sources, RenderConfig::default());
        assert!(eof_rendered.contains("unexpected end of file"));
    }

    #[test]
    fn renders_valid_escaped_json() {
        let mut sources = SourceMap::new();
        let fid = sources.add_file("a\"b\\c.slime", "let s = \"hi\"\n");
        let diag = Diagnostic::error("bad \"token\"\n\t\x01")
            .with_code("E0001")
            .with_primary(Span::new(fid, 8, 12), "here");
        let json = render_diagnostics_json(&[diag], &sources);
        assert!(json.starts_with('['));
        assert!(json.ends_with(']'));
        assert!(json.contains("\"schema_version\":1"));
        assert!(json.contains("\"severity\":\"error\""));
        assert!(json.contains("\"code\":\"E0001\""));
        assert!(json.contains("bad \\\"token\\\"\\n\\t\\u0001"));
        assert!(json.contains("\"file\":\"a\\\"b\\\\c.slime\""));
        assert!(json.contains("\"start_line\":1,\"start_col\":9,\"end_line\":1,\"end_col\":13"));
    }

    #[test]
    fn renders_suggestion_machine_applicable_metadata() {
        let mut sources = SourceMap::new();
        let fid = sources.add_file("fix.slime", "Option::None\n");
        let diag = Diagnostic::error("`::` is not used in Slime")
            .with_code("E0008")
            .with_primary(Span::new(fid, 6, 8), "unexpected `::`")
            .with_suggestion(Suggestion::safe("replace `::` with `.`", Span::new(fid, 6, 8), "."));
        let json = render_diagnostics_json(&[diag], &sources);
        assert!(json.contains("\"file\":\"fix.slime\""));
        assert!(json.contains("\"byte_range\":[6,8]"));
        assert!(json.contains("\"replacement\":\".\""));
        assert!(json.contains("\"applicability\":\"machine-applicable\""));
        assert!(json.contains("\"tier\":\"safe\""));
        assert!(json.contains("\"safe\":true"));
    }

    #[test]
    fn expands_tabs_and_preserves_caret_alignment() {
        let mut sources = SourceMap::new();
        let fid = sources.add_file("tab.slime", "\tlet x = 1\n");
        let diag = Diagnostic::warning("unused variable `x`")
            .with_primary(Span::new(fid, 5, 6), "never read");
        let rendered = render_diagnostic_human(&diag, &sources, RenderConfig::default());
        assert!(rendered.contains("    let x = 1"));
        assert!(rendered.contains("        ^ never read"));
    }
}
