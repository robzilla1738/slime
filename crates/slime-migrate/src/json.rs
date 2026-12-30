//! Minimal zero-dependency JSON writer for structured migration reports.

use std::fmt::Write as _;

/// Writes a properly escaped JSON string literal including surrounding quotes.
pub fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Returns an escaped JSON string literal.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    write_str(&mut out, s);
    out
}

/// Writes an indented JSON key followed by `: `.
pub fn write_key(out: &mut String, indent: usize, key: &str) {
    for _ in 0..indent {
        out.push(' ');
    }
    write_str(out, key);
    out.push_str(": ");
}

/// Writes a comma separator if `first` is false, then sets it to false.
pub fn write_sep(out: &mut String, first: &mut bool) {
    if !*first {
        out.push(',');
    }
    out.push('\n');
    *first = false;
}

/// Writes a JSON string array with single-line compact formatting when empty.
pub fn write_str_array(out: &mut String, items: &[String]) {
    if items.is_empty() {
        out.push_str("[]");
        return;
    }
    out.push('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        write_str(out, item);
    }
    out.push(']');
}
