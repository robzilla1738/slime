//! Lexer for C11 source files with comment preservation and `#define` extraction.

use crate::common::SourceComment;

/// Token payload emitted by the C lexer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokKind {
    /// Identifier or keyword.
    Ident(String),
    /// Integer literal with optional base prefix and C suffixes.
    Int(String),
    /// Floating-point literal with optional suffix.
    Float(String),
    /// Double-quoted string literal (unescaped).
    Str(String),
    /// Single-quoted char literal (raw contents).
    Char(String),
    /// Punctuation or operator token.
    Sym(&'static str),
    /// End of file.
    Eof,
}

/// Token paired with its 1-based line number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// Token kind and payload.
    pub kind: TokKind,
    /// 1-based starting line number.
    pub line: usize,
}

/// Simple `#define NAME VALUE` directive captured during lexing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CDefine {
    /// Macro name.
    pub name: String,
    /// Optional function-like parameter names (`Some` means function-like macro).
    pub params: Option<Vec<String>>,
    /// Trimmed replacement body.
    pub body: String,
    /// 1-based line number.
    pub line: usize,
}

/// Output of C tokenization.
pub struct LexOutput {
    /// Non-comment, non-directive tokens ending with `TokKind::Eof`.
    pub tokens: Vec<Token>,
    /// Captured comments in source order.
    pub comments: Vec<SourceComment>,
    /// Captured `#define` directives.
    pub defines: Vec<CDefine>,
}

/// Tokenizes C source text, capturing comments and `#define` directives.
pub fn tokenize(src: &str) -> Result<LexOutput, (usize, String)> {
    scan(src, |_, _, _| {})
}

pub(super) fn scan(src: &str, mut directive_at: impl FnMut(usize, usize, &str)) -> Result<LexOutput, (usize, String)> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut at_line_start = true;
    let mut tokens = Vec::with_capacity(src.len() / 4);
    let mut comments = Vec::new();
    let mut defines = Vec::new();

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            at_line_start = true;
            continue;
        }
        if b == b' ' || b == b'\t' || b == b'\r' {
            i += 1;
            continue;
        }
        // Line continuation backslash outside strings.
        if b == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            i += 2;
            line += 1;
            continue;
        }
        if at_line_start && b == b'#' {
            let start_line = line;
            i += 1;
            let mut directive = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    i += 2;
                    line += 1;
                    directive.push(' ');
                    continue;
                }
                if bytes[i] == b'\n' {
                    break;
                }
                let ch = src[i..].chars().next().unwrap_or(' ');
                directive.push(ch);
                i += ch.len_utf8();
            }
            directive_at(start_line, line, directive.trim());
            if let Some(def) = parse_define(directive.trim(), start_line) {
                defines.push(def);
            }
            at_line_start = false;
            continue;
        }
        at_line_start = false;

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
        if b == b'"' {
            let (val, next_i, next_line) = lex_string(src, i, line, b'"')?;
            i = next_i;
            line = next_line;
            tokens.push(Token {
                kind: TokKind::Str(val),
                line,
            });
            continue;
        }
        if b == b'\'' {
            let start_line = line;
            i += 1;
            let mut raw = String::new();
            let mut closed = false;
            while i < bytes.len() {
                let ch = src[i..].chars().next().unwrap_or('\0');
                if ch == '\'' {
                    i += 1;
                    closed = true;
                    break;
                }
                if ch == '\\' {
                    raw.push('\\');
                    i += 1;
                    if i >= bytes.len() {
                        break;
                    }
                    let esc = src[i..].chars().next().unwrap_or('\0');
                    raw.push(esc);
                    i += esc.len_utf8();
                } else {
                    if ch == '\n' {
                        break;
                    }
                    raw.push(ch);
                    i += ch.len_utf8();
                }
            }
            if !closed {
                return Err((start_line, "unterminated char literal".to_owned()));
            }
            tokens.push(Token {
                kind: TokKind::Char(raw),
                line: start_line,
            });
            continue;
        }
        if b.is_ascii_digit() || (b == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            let start_line = line;
            let mut is_float = b == b'.';
            if b == b'0' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'x' | b'X' | b'b' | b'B') {
                i += 2;
                while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'\'') {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'.' {
                    is_float = true;
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                        i += 1;
                    }
                }
                if i < bytes.len() && matches!(bytes[i], b'p' | b'P') {
                    is_float = true;
                    i += 1;
                    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            } else {
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'\'') {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'.' {
                    is_float = true;
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
                    is_float = true;
                    i += 1;
                    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let suf_start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            let suf = &src[suf_start..i];
            if (suf.contains('f') || suf.contains('F'))
                && !(b == b'0'
                    && src[start..].starts_with("0x")
                    && !src[start..suf_start].contains('.')
                    && !src[start..suf_start].contains('p'))
            {
                is_float = true;
            }
            tokens.push(Token {
                kind: if is_float {
                    TokKind::Float(src[start..i].to_owned())
                } else {
                    TokKind::Int(src[start..i].to_owned())
                },
                line: start_line,
            });
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$') {
                i += 1;
            }
            // Handle L"...", u"...", U"...", u8"..." prefixed string literals cleanly.
            let word = &src[start..i];
            if matches!(word, "L" | "u" | "U" | "u8") && i < bytes.len() && bytes[i] == b'"' {
                let (val, next_i, next_line) = lex_string(src, i, line, b'"')?;
                i = next_i;
                line = next_line;
                tokens.push(Token {
                    kind: TokKind::Str(val),
                    line,
                });
                continue;
            }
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
        tokens.push(Token {
            kind: TokKind::Sym(sym),
            line,
        });
    }

    tokens.push(Token {
        kind: TokKind::Eof,
        line,
    });
    Ok(LexOutput {
        tokens,
        comments,
        defines,
    })
}

fn lex_string(src: &str, start: usize, mut line: usize, quote: u8) -> Result<(String, usize, usize), (usize, String)> {
    let bytes = src.as_bytes();
    let start_line = line;
    let mut i = start + 1;
    let mut val = String::new();
    while i < bytes.len() {
        let ch = src[i..].chars().next().unwrap_or('\0');
        if ch as u32 == quote as u32 {
            return Ok((val, i + 1, line));
        }
        if ch == '\\' {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            let esc = src[i..].chars().next().unwrap_or('\0');
            i += esc.len_utf8();
            match esc {
                'n' => val.push('\n'),
                'r' => val.push('\r'),
                't' => val.push('\t'),
                '0' => val.push('\0'),
                '\\' => val.push('\\'),
                '"' => val.push('"'),
                '\'' => val.push('\''),
                '\n' => line += 1,
                other => val.push(other),
            }
        } else {
            if ch == '\n' {
                line += 1;
            }
            val.push(ch);
            i += ch.len_utf8();
        }
    }
    Err((start_line, "unterminated string literal".to_owned()))
}

fn parse_define(trimmed: &str, line: usize) -> Option<CDefine> {
    let rest = trimmed.strip_prefix("define")?.trim_start();
    let name_end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    if name_end == 0 {
        return None;
    }
    let name = rest[..name_end].to_owned();
    let after = &rest[name_end..];
    if let Some(p_rest) = after.strip_prefix('(') {
        let close = p_rest.find(')')?;
        let params: Vec<String> = p_rest[..close]
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let body = strip_inline_comment(p_rest[close + 1..].trim()).to_owned();
        Some(CDefine {
            name,
            params: Some(params),
            body,
            line,
        })
    } else {
        let body = strip_inline_comment(after.trim()).to_owned();
        Some(CDefine {
            name,
            params: None,
            body,
            line,
        })
    }
}

pub(super) fn strip_inline_comment(s: &str) -> &str {
    let s = s.split("//").next().unwrap_or(s);
    if let Some(idx) = s.find("/*") {
        s[..idx].trim()
    } else {
        s.trim()
    }
}

fn match_sym(rest: &str) -> Option<&'static str> {
    const SYMS: &[&str] = &[
        "<<=", ">>=", "...",
        "->", "++", "--", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||",
        "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
        "(", ")", "{", "}", "[", "]", ",", ";", ":", ".", "?",
        "+", "-", "*", "/", "%", "&", "|", "^", "!", "~", "=", "<", ">",
    ];
    SYMS.iter().copied().find(|s| rest.starts_with(s))
}
