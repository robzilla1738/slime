//! Source-level comment extraction preserving line comments, doc comments, and block comments.

/// Kind of comment captured from the original Rust source file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommentKind {
    /// `// ...` non-doc line comment.
    Line,
    /// `/// ...` outer doc comment.
    OuterDoc,
    /// `//! ...` inner doc comment.
    InnerDoc,
    /// `/* ... */` block comment (may span multiple lines).
    Block,
}

/// A single comment extracted from Rust source text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceComment {
    /// 1-based starting line number in the original source.
    pub line: usize,
    /// 1-based ending line number in the original source.
    pub end_line: usize,
    /// Comment flavor.
    pub kind: CommentKind,
    /// Raw comment text (including delimiter prefix/suffix).
    pub text: String,
    /// True when no code token appeared earlier on the same line.
    pub leading: bool,
}

/// Cursor that emits preserved comments in source order aligned with `proc_macro2` line numbers.
///
/// Tracks `emitted_count` strictly when comments are actually written into output text,
/// never when entries are skipped.
#[derive(Clone, Debug, Default)]
pub struct CommentCursor {
    comments: Vec<SourceComment>,
    consumed: Vec<bool>,
    next: usize,
    emitted_count: usize,
}

impl CommentCursor {
    /// Scans `src` for all Rust comments, accurately skipping string, raw-string, byte-string, and char literals.
    pub fn scan(src: &str) -> Self {
        let bytes = src.as_bytes();
        let mut i = 0usize;
        let mut line = 1usize;
        let mut line_has_code = false;
        let mut comments = Vec::new();

        while i < bytes.len() {
            let b = bytes[i];
            match b {
                b'\n' => {
                    line += 1;
                    line_has_code = false;
                    i += 1;
                }
                b' ' | b'\t' | b'\r' => {
                    i += 1;
                }
                // Raw strings: r"...", r#"..."#, br"...", br#"..."#, cr"..."
                b'r' | b'b' | b'c' => {
                    if let Some(end) = skip_raw_string(bytes, i) {
                        line += count_newlines(&bytes[i..end]);
                        line_has_code = true;
                        i = end;
                    } else if b == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        let end = skip_char_lit(bytes, i + 1);
                        line += count_newlines(&bytes[i..end]);
                        line_has_code = true;
                        i = end;
                    } else if (b == b'b' || b == b'c') && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                        let end = skip_string_lit(bytes, i + 1);
                        line += count_newlines(&bytes[i..end]);
                        line_has_code = true;
                        i = end;
                    } else {
                        line_has_code = true;
                        i = skip_ident(bytes, i);
                    }
                }
                b'"' => {
                    let end = skip_string_lit(bytes, i);
                    line += count_newlines(&bytes[i..end]);
                    line_has_code = true;
                    i = end;
                }
                b'\'' => {
                    if let Some(end) = skip_char_or_lifetime(bytes, i) {
                        line += count_newlines(&bytes[i..end]);
                        i = end;
                    } else {
                        i += 1;
                    }
                    line_has_code = true;
                }
                b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                    let start = i;
                    let start_line = line;
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                    let text = src[start..i].trim_end_matches('\r').to_owned();
                    let kind = if text.starts_with("///") && !text.starts_with("////") {
                        CommentKind::OuterDoc
                    } else if text.starts_with("//!") {
                        CommentKind::InnerDoc
                    } else {
                        CommentKind::Line
                    };
                    comments.push(SourceComment {
                        line: start_line,
                        end_line: start_line,
                        kind,
                        text,
                        leading: !line_has_code,
                    });
                }
                b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                    let start = i;
                    let start_line = line;
                    i += 2;
                    let mut depth = 1usize;
                    while i < bytes.len() && depth > 0 {
                        if bytes[i] == b'\n' {
                            line += 1;
                            i += 1;
                        } else if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                            depth += 1;
                            i += 2;
                        } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                            depth -= 1;
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                    let text = src[start..i].to_owned();
                    let kind = if text.starts_with("/**") && !text.starts_with("/***") && text != "/**/" {
                        CommentKind::OuterDoc
                    } else if text.starts_with("/*!") {
                        CommentKind::InnerDoc
                    } else {
                        CommentKind::Block
                    };
                    comments.push(SourceComment {
                        line: start_line,
                        end_line: line,
                        kind,
                        text,
                        leading: !line_has_code,
                    });
                }
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                    line_has_code = true;
                    i = skip_ident(bytes, i);
                }
                _ => {
                    line_has_code = true;
                    i += 1;
                }
            }
        }

        let consumed = vec![false; comments.len()];
        Self {
            comments,
            consumed,
            next: 0,
            emitted_count: 0,
        }
    }

    /// Total number of comments discovered in the source file.
    pub fn total(&self) -> usize {
        self.comments.len()
    }

    /// Exact number of comments actually written into emitted Slime text.
    pub fn emitted(&self) -> usize {
        self.emitted_count
    }

    /// Records `count` comments as genuinely written into the output buffer.
    pub fn record_emitted(&mut self, count: usize) {
        self.emitted_count = (self.emitted_count + count).min(self.comments.len());
    }

    fn advance_consumed(&mut self) {
        while self.next < self.comments.len() && self.consumed[self.next] {
            self.next += 1;
        }
    }

    /// Marks a scanned doc comment within `start_line..=end_line` as skipped (handled elsewhere)
    /// without incrementing `emitted_count`.
    pub fn skip_doc_in_range(&mut self, start_line: usize, end_line: usize) -> bool {
        if start_line == 0 {
            return false;
        }
        let max_end = end_line.max(start_line);
        let mut idx = self.next;
        while let Some(c) = self.comments.get(idx) {
            if c.line > max_end {
                break;
            }
            if !self.consumed[idx]
                && matches!(c.kind, CommentKind::OuterDoc | CommentKind::InnerDoc)
                && c.line >= start_line
                && c.end_line <= max_end
            {
                self.consumed[idx] = true;
                if idx == self.next {
                    self.advance_consumed();
                }
                return true;
            }
            idx += 1;
        }
        false
    }

    /// Marks a scanned doc comment within `start_line..=end_line` as already emitted via
    /// `#[doc]` attributes so it is never re-emitted inside an item body or at EOF.
    pub fn consume_doc_in_range(&mut self, start_line: usize, end_line: usize) -> bool {
        if start_line == 0 {
            return false;
        }
        let max_end = end_line.max(start_line);
        let mut idx = self.next;
        while let Some(c) = self.comments.get(idx) {
            if c.line > max_end {
                break;
            }
            if !self.consumed[idx]
                && matches!(c.kind, CommentKind::OuterDoc | CommentKind::InnerDoc)
                && c.line >= start_line
                && c.end_line <= max_end
            {
                self.consumed[idx] = true;
                self.emitted_count = (self.emitted_count + 1).min(self.comments.len());
                if idx == self.next {
                    self.advance_consumed();
                }
                return true;
            }
            idx += 1;
        }
        false
    }

    /// Drains all inner doc comments (`//!` / `/*!`) before the first item.
    pub fn take_inner_docs(&mut self) -> Vec<SourceComment> {
        let mut out = Vec::new();
        while let Some(c) = self.comments.get(self.next) {
            if self.consumed[self.next] {
                self.next += 1;
                continue;
            }
            if c.kind == CommentKind::InnerDoc {
                out.push(c.clone());
                self.next += 1;
            } else {
                break;
            }
        }
        out
    }

    /// Drains comments whose start line is strictly before `line`.
    /// When `include_doc` is true, doc comments are returned so orphan/inner docs are preserved verbatim.
    /// When `include_doc` is false, doc comments are NOT counted as emitted.
    pub fn take_before(&mut self, line: usize, include_doc: bool) -> Vec<SourceComment> {
        let mut out = Vec::new();
        while let Some(c) = self.comments.get(self.next) {
            if self.consumed[self.next] {
                self.next += 1;
                continue;
            }
            if c.line >= line {
                break;
            }
            if include_doc || !matches!(c.kind, CommentKind::OuterDoc | CommentKind::InnerDoc) {
                out.push(c.clone());
            }
            self.next += 1;
        }
        out
    }

    /// Drains trailing comments appearing on `line` after code.
    pub fn take_trailing(&mut self, line: usize) -> Vec<SourceComment> {
        let mut out = Vec::new();
        while let Some(c) = self.comments.get(self.next) {
            if self.consumed[self.next] {
                self.next += 1;
                continue;
            }
            if c.line == line && !c.leading {
                out.push(c.clone());
                self.next += 1;
            } else {
                break;
            }
        }
        out
    }

    /// Drains all remaining comments at end of file (including orphan doc comments).
    pub fn take_remaining(&mut self) -> Vec<SourceComment> {
        let mut out = Vec::new();
        while let Some(c) = self.comments.get(self.next) {
            if !self.consumed[self.next] {
                out.push(c.clone());
            }
            self.next += 1;
        }
        out
    }
}

fn count_newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| b == b'\n').count()
}

fn skip_ident(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    i
}

fn skip_string_lit(bytes: &[u8], mut i: usize) -> usize {
    i += 1; // opening '"'
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i = (i + 2).min(bytes.len()),
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    i
}

fn skip_raw_string(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    if bytes[i] == b'b' || bytes[i] == b'c' {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'r' {
        return None;
    }
    i += 1;
    let mut hashes = 0usize;
    while i < bytes.len() && bytes[i] == b'#' {
        hashes += 1;
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'"' {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && i + 1 + matched < bytes.len() && bytes[i + 1 + matched] == b'#' {
                matched += 1;
            }
            if matched == hashes {
                return Some(i + 1 + hashes);
            }
        }
        i += 1;
    }
    Some(bytes.len())
}

fn skip_char_lit(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    if i < bytes.len() && bytes[i] == b'\\' {
        i += 2;
        while i < bytes.len() && bytes[i] != b'\'' && bytes[i] != b'\n' {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'\'' {
            return i + 1;
        }
        return i.min(bytes.len());
    }
    if i < bytes.len() {
        let step = utf8_char_len(bytes[i]);
        i = (i + step).min(bytes.len());
    }
    if i < bytes.len() && bytes[i] == b'\'' {
        i + 1
    } else {
        start + 1
    }
}

fn skip_char_or_lifetime(bytes: &[u8], start: usize) -> Option<usize> {
    let i = start + 1;
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'\\' {
        return Some(skip_char_lit(bytes, start));
    }
    let step = utf8_char_len(bytes[i]);
    if i + step < bytes.len() && bytes[i + step] == b'\'' {
        return Some(i + step + 1);
    }
    if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
        return Some(skip_ident(bytes, i));
    }
    None
}

fn utf8_char_len(lead: u8) -> usize {
    if lead < 0x80 {
        1
    } else if lead < 0xE0 {
        2
    } else if lead < 0xF0 {
        3
    } else {
        4
    }
}
