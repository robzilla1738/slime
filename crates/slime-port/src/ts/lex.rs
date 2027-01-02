//! Lexer for TypeScript source files with template literals, BigInt, regex disambiguation,
//! and comment capture.

use crate::common::SourceComment;

/// Token payload emitted by the TypeScript lexer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokKind {
    /// Identifier or keyword.
    Ident(String),
    /// Numeric literal (integer, float, or BigInt ending in `n`).
    Num(String),
    /// Single- or double-quoted string literal (unescaped).
    Str(String),
    /// Simple template literal text with `${...}` placeholder spans kept as raw segments.
    Template(Vec<TemplatePart>),
    /// Regular expression literal text `/pattern/flags`.
    Regex(String),
    /// Operator or delimiter.
    Sym(&'static str),
    /// End of file.
    Eof,
}

/// Segment inside a TypeScript template literal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TemplatePart {
    /// Literal text chunk.
    Text(String),
    /// Raw expression source inside `${...}`.
    Expr(String),
}

/// Token paired with its 1-based line number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// Token payload.
    pub kind: TokKind,
    /// 1-based starting line number.
    pub line: usize,
}

/// Output of TypeScript tokenization.
pub struct LexOutput {
    /// Non-comment tokens ending with `TokKind::Eof`.
    pub tokens: Vec<Token>,
    /// Captured comments in source order.
    pub comments: Vec<SourceComment>,
}

/// Tokenizes TypeScript source text while preserving comments.
pub fn tokenize(src: &str) -> Result<LexOutput, (usize, String)> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut tokens: Vec<Token> = Vec::with_capacity(src.len() / 4);
    let mut comments = Vec::new();
    let mut prev_allows_regex = true;
    // Skip leading Unix shebang (e.g. `#!/usr/bin/env node`).
    if bytes.starts_with(b"#!") {
        while i < bytes.len() && bytes[i] != b'\n' {
            i += 1;
        }
    }

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b == b' ' || b == b'\t' || b == b'\r' {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let start = i;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            let text = src[start..i].trim_end_matches('\r').to_owned();
            comments.push(SourceComment {
                line,
                is_doc: text.starts_with("///"),
                text,
                consumed: false,
            });
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            let start_line = line;
            i += 2;
            let mut closed = false;
            while i + 1 < bytes.len() {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err((start_line, "unterminated block comment".to_owned()));
            }
            let text = src[start..i].to_owned();
            comments.push(SourceComment {
                line: start_line,
                is_doc: text.starts_with("/**") && !text.starts_with("/***"),
                text,
                consumed: false,
            });
            continue;
        }
        if b == b'/' && prev_allows_regex {
            let start = i;
            let start_line = line;
            i += 1;
            let mut in_class = false;
            let mut closed = false;
            while i < bytes.len() && bytes[i] != b'\n' {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'[' {
                    in_class = true;
                } else if bytes[i] == b']' {
                    in_class = false;
                } else if bytes[i] == b'/' && !in_class {
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if closed {
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                tokens.push(Token {
                    kind: TokKind::Regex(src[start..i].to_owned()),
                    line: start_line,
                });
                prev_allows_regex = false;
                continue;
            }
            // Fall through as `/` operator if unclosed.
            i = start;
        }
        if b == b'"' || b == b'\'' {
            let quote = b;
            let start_line = line;
            i += 1;
            let mut val = String::new();
            let mut closed = false;
            while i < bytes.len() {
                let ch = src[i..].chars().next().unwrap_or('\0');
                if ch as u32 == quote as u32 {
                    i += 1;
                    closed = true;
                    break;
                }
                if ch == '\\' {
                    i += 1;
                    if i >= bytes.len() {
                        break;
                    }
                    push_js_escape(src, &mut i, &mut val);
                } else {
                    if ch == '\n' {
                        line += 1;
                    }
                    val.push(ch);
                    i += ch.len_utf8();
                }
            }
            if !closed {
                return Err((start_line, "unterminated string literal".to_owned()));
            }
            tokens.push(Token {
                kind: TokKind::Str(val),
                line: start_line,
            });
            prev_allows_regex = false;
            continue;
        }
        if b == b'`' {
            let start_line = line;
            i += 1;
            let mut parts = Vec::new();
            let mut cur_text = String::new();
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'`' {
                    if !cur_text.is_empty() {
                        parts.push(TemplatePart::Text(cur_text));
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 1;
                    push_js_escape(src, &mut i, &mut cur_text);
                    continue;
                }
                if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                    if !cur_text.is_empty() {
                        parts.push(TemplatePart::Text(std::mem::take(&mut cur_text)));
                    }
                    i += 2;
                    let expr_start = i;
                    skip_template_expr(src, &mut i, &mut line);
                    parts.push(TemplatePart::Expr(src[expr_start..i].trim().to_owned()));
                    if i < bytes.len() {
                        i += 1;
                    }
                    continue;
                }
                let ch = src[i..].chars().next().unwrap_or('\0');
                if ch == '\n' {
                    line += 1;
                }
                cur_text.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                return Err((start_line, "unterminated template literal".to_owned()));
            }
            tokens.push(Token {
                kind: TokKind::Template(parts),
                line: start_line,
            });
            prev_allows_regex = false;
            continue;
        }
        if b.is_ascii_digit() || (b == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            let start_line = line;
            if b == b'0' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O') {
                i += 2;
                while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
            } else {
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                    i += 1;
                    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
                if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
                    i += 1;
                    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
            }
            if i < bytes.len() && bytes[i] == b'n' {
                i += 1;
            }
            tokens.push(Token {
                kind: TokKind::Num(src[start..i].to_owned()),
                line: start_line,
            });
            prev_allows_regex = false;
            continue;
        }
        if b.is_ascii_alphabetic()
            || b == b'_'
            || b == b'$'
            || (b == b'#'
                && bytes
                    .get(i + 1)
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_' || *c == b'$'))
        {
            let start = i;
            if b == b'#' {
                i += 1;
            }
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$') {
                i += 1;
            }
            let word = &src[start..i];
            prev_allows_regex = matches!(
                word,
                "return" | "throw" | "case" | "else" | "in" | "of" | "typeof" | "void" | "delete" | "new" | "await" | "yield"
            );
            tokens.push(Token {
                kind: TokKind::Ident(word.to_owned()),
                line,
            });
            continue;
        }
        let rest = &src[i..];
        let sym = match_sym(rest).ok_or_else(|| {
            let ch = rest.chars().next().unwrap_or('?');
            (line, format!("unexpected character `{ch}`"))
        })?;
        i += sym.len();
        prev_allows_regex = !matches!(sym, ")" | "]" | "++" | "--");
        tokens.push(Token {
            kind: TokKind::Sym(sym),
            line,
        });
    }

    tokens.push(Token {
        kind: TokKind::Eof,
        line,
    });
    Ok(LexOutput { tokens, comments })
}

fn push_js_escape(src: &str, i: &mut usize, out: &mut String) {
    let esc = src[*i..].chars().next().unwrap_or('\0');
    *i += esc.len_utf8();
    match esc {
        'n' => out.push('\n'),
        'r' => out.push('\r'),
        't' => out.push('\t'),
        '0' => out.push('\0'),
        '\\' => out.push('\\'),
        '"' => out.push('"'),
        '\'' => out.push('\''),
        'x' => {
            if let Some(hex) = src.get(*i..*i + 2) {
                if let Ok(code) = u32::from_str_radix(hex, 16) {
                    if let Some(ch) = char::from_u32(code) {
                        *i += 2;
                        out.push(ch);
                        return;
                    }
                }
            }
            out.push('x');
        }
        'u' => {
            if src.as_bytes().get(*i) == Some(&b'{') {
                if let Some(end_rel) = src[*i + 1..].find('}') {
                    let hex = &src[*i + 1..*i + 1 + end_rel];
                    if let Ok(code) = u32::from_str_radix(hex, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            *i += end_rel + 2;
                            out.push(ch);
                            return;
                        }
                    }
                }
            } else if let Some(hex) = src.get(*i..*i + 4) {
                if let Ok(code) = u32::from_str_radix(hex, 16) {
                    if let Some(ch) = char::from_u32(code) {
                        *i += 4;
                        out.push(ch);
                        return;
                    }
                }
            }
            out.push('u');
        }
        other => out.push(other),
    }
}

fn skip_template_expr(src: &str, i: &mut usize, line: &mut usize) {
    let bytes = src.as_bytes();
    let mut depth = 1usize;
    while *i < bytes.len() && depth > 0 {
        let b = bytes[*i];
        if b == b'\n' {
            *line += 1;
            *i += 1;
        } else if b == b'"' || b == b'\'' {
            let quote = b;
            *i += 1;
            while *i < bytes.len() {
                if bytes[*i] == b'\\' {
                    *i = (*i + 2).min(bytes.len());
                    continue;
                }
                if bytes[*i] == b'\n' {
                    *line += 1;
                }
                let done = bytes[*i] == quote;
                *i += 1;
                if done {
                    break;
                }
            }
        } else if b == b'`' {
            *i += 1;
            while *i < bytes.len() {
                if bytes[*i] == b'\\' {
                    *i = (*i + 2).min(bytes.len());
                    continue;
                }
                if bytes[*i] == b'\n' {
                    *line += 1;
                }
                if bytes[*i] == b'$' && bytes.get(*i + 1) == Some(&b'{') {
                    *i += 2;
                    skip_template_expr(src, i, line);
                    if *i < bytes.len() {
                        *i += 1;
                    }
                    continue;
                }
                let done = bytes[*i] == b'`';
                *i += 1;
                if done {
                    break;
                }
            }
        } else if b == b'/' && bytes.get(*i + 1) == Some(&b'/') {
            while *i < bytes.len() && bytes[*i] != b'\n' {
                *i += 1;
            }
                } else if b == b'/' && bytes.get(*i + 1) == Some(&b'*') {
            *i += 2;
            while *i + 1 < bytes.len() {
                if bytes[*i] == b'\n' {
                    *line += 1;
                }
                if bytes[*i] == b'*' && bytes[*i + 1] == b'/' {
                    *i += 2;
                    break;
                }
                *i += 1;
            }
        } else if b == b'/' && bytes.get(*i + 1).is_some_and(|c| *c != b'\n') && {
            let mut k = *i;
            while k > 0 && matches!(bytes[k - 1], b' ' | b'\t') {
                k -= 1;
            }
            k == 0 || matches!(bytes[k - 1], b'(' | b',' | b'=' | b':' | b'[' | b'{' | b'!' | b'?' | b'&' | b'|' | b';')
        } {
            let start_re = *i;
            *i += 1;
            let mut in_cls = false;
            let mut closed = false;
            while *i < bytes.len() && bytes[*i] != b'\n' {
                if bytes[*i] == b'\\' {
                    *i = (*i + 2).min(bytes.len());
                    continue;
                }
                if bytes[*i] == b'[' {
                    in_cls = true;
                } else if bytes[*i] == b']' {
                    in_cls = false;
                } else if bytes[*i] == b'/' && !in_cls {
                    *i += 1;
                    closed = true;
                    break;
                }
                *i += 1;
            }
            if !closed {
                *i = start_re + 1;
            }
        } else if b == b'{' {
            depth += 1;
            *i += 1;
        } else if b == b'}' {
            depth -= 1;
            if depth == 0 {
                break;
            }
            *i += 1;
        } else {
            *i += 1;
        }
    }
}

fn match_sym(rest: &str) -> Option<&'static str> {
    const SYMS: &[&str] = &[
        ">>>=", ">>>", "===", "!==", "<<=", ">>=", "??=", "&&=", "||=", "**=", "...",
        "=>", "??", "?.", "++", "--", "&&", "||", "==", "!=", "<=", ">=",
        "<<", ">>", "**", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
        "(", ")", "{", "}", "[", "]", ",", ";", ":", ".", "?", "@",
        "+", "-", "*", "/", "%", "&", "|", "^", "!", "~", "=", "<", ">",
    ];
    SYMS.iter().copied().find(|s| rest.starts_with(s))
}
