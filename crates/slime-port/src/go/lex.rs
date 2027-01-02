//! Lexer for Go source files with spec-accurate automatic semicolon insertion.

use crate::common::SourceComment;

/// Token payload emitted by the Go lexer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokKind {
    /// Identifier or keyword.
    Ident(String),
    /// Integer literal (hex/oct/bin/dec, underscores preserved).
    Int(String),
    /// Floating-point literal.
    Float(String),
    /// String literal (interpreted or raw, unescaped UTF-8).
    Str(String),
    /// Interpreted string literal containing non-UTF-8 raw bytes (e.g. `"\xff"`).
    ByteStr(Vec<u8>),
    /// Rune literal (raw contents).
    Rune(String),
    /// Operator or delimiter (including inserted `;`).
    Sym(&'static str),
    /// End of file.
    Eof,
}

/// Token paired with its 1-based line number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// Token kind.
    pub kind: TokKind,
    /// 1-based starting line number.
    pub line: usize,
}

/// Output of Go tokenization.
pub struct LexOutput {
    /// Token stream with Go automatic semicolons inserted.
    pub tokens: Vec<Token>,
    /// Captured comments in source order.
    pub comments: Vec<SourceComment>,
}

/// Tokenizes Go source text, preserving comments and applying Go semicolon insertion.
pub fn tokenize(src: &str) -> Result<LexOutput, (usize, String)> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut tokens: Vec<Token> = Vec::with_capacity(src.len() / 4);
    let mut comments = Vec::new();
    let mut insert_semi = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            if insert_semi {
                tokens.push(Token {
                    kind: TokKind::Sym(";"),
                    line,
                });
                insert_semi = false;
            }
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
                is_doc: true,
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
            comments.push(SourceComment {
                line: start_line,
                is_doc: false,
                text: src[start..i].to_owned(),
                consumed: false,
            });
            continue;
        }
        if b == b'`' {
            let start_line = line;
            i += 1;
            let start = i;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'\n' {
                    line += 1;
                }
                if bytes[i] == b'`' {
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err((start_line, "unterminated raw string literal".to_owned()));
            }
            let val = src[start..i].replace('\r', "");
            i += 1;
            tokens.push(Token {
                kind: TokKind::Str(val),
                line: start_line,
            });
            insert_semi = true;
            continue;
        }
        if b == b'"' {
            let start_line = line;
            i += 1;
            let mut val = Vec::new();
            let mut closed = false;
            while i < bytes.len() {
                let byte = bytes[i];
                i += 1;
                match byte {
                    b'"' => { closed = true; break; }
                    b'\\' => {
                        let escaped = escape(&src[i..], start_line)?;
                        i += escaped.1;
                        if escaped.2 {
                            val.push(escaped.0 as u8);
                        } else {
                            let scalar = char::from_u32(escaped.0)
                                .ok_or((start_line, "invalid escaped scalar".to_owned()))?;
                            val.extend_from_slice(scalar.encode_utf8(&mut [0; 4]).as_bytes());
                        }
                    }
                    b'\n' => break,
                    _ => val.push(byte),
                }
            }
            if !closed {
                return Err((start_line, "unterminated string literal".to_owned()));
            }
            let tok = match String::from_utf8(val) {
                Ok(s) => TokKind::Str(s),
                Err(e) => TokKind::ByteStr(e.into_bytes()),
            };
            tokens.push(Token {
                kind: tok,
                line: start_line,
            });
            insert_semi = true;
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
                    raw.push(ch);
                    i += ch.len_utf8();
                }
            }
            if !closed {
                return Err((start_line, "unterminated rune literal".to_owned()));
            }
            tokens.push(Token {
                kind: TokKind::Rune(raw),
                line: start_line,
            });
            insert_semi = true;
            continue;
        }
        if b.is_ascii_digit() || (b == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            let start_line = line;
            let mut is_float = b == b'.';
            if b == b'0' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O') {
                let is_hex = matches!(bytes[i + 1], b'x' | b'X');
                i += 2;
                while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
                if is_hex && i < bytes.len() && bytes[i] == b'.' && !(i + 1 < bytes.len() && bytes[i + 1] == b'.') {
                    is_float = true;
                    i += 1;
                    while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
                if is_hex && i < bytes.len() && matches!(bytes[i], b'p' | b'P') {
                    is_float = true;
                    i += 1;
                    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
            } else {
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1] != b'.' {
                    is_float = true;
                    i += 1;
                    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
                if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
                    is_float = true;
                    i += 1;
                    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                    while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                        i += 1;
                    }
                }
            }
            if i < bytes.len() && bytes[i] == b'i' {
                i += 1;
            }
            tokens.push(Token {
                kind: if is_float {
                    TokKind::Float(src[start..i].to_owned())
                } else {
                    TokKind::Int(src[start..i].to_owned())
                },
                line: start_line,
            });
            insert_semi = true;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &src[start..i];
            insert_semi = !matches!(
                word,
                "package" | "import" | "func" | "type" | "var" | "const"
                    | "struct" | "interface" | "map" | "chan" | "if" | "else"
                    | "for" | "range" | "switch" | "case" | "default" | "select"
                    | "go" | "defer" | "goto"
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
        insert_semi = matches!(sym, "++" | "--" | ")" | "]" | "}");
        tokens.push(Token {
            kind: TokKind::Sym(sym),
            line,
        });
    }
    if insert_semi {
        tokens.push(Token {
            kind: TokKind::Sym(";"),
            line,
        });
    }
    tokens.push(Token {
        kind: TokKind::Eof,
        line,
    });
    Ok(LexOutput { tokens, comments })
}

fn match_sym(rest: &str) -> Option<&'static str> {
    const SYMS: &[&str] = &[
        "&^=", "<<=", ">>=", "...",
        ":=", "<-", "++", "--", "&&", "||", "==", "!=", "<=", ">=",
        "<<", ">>", "&^", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
        "(", ")", "{", "}", "[", "]", ",", ";", ":", ".",
        "+", "-", "*", "/", "%", "&", "|", "^", "!", "=", "<", ">", "~",
    ];
    SYMS.iter().copied().find(|s| rest.starts_with(s))
}

// Byte escapes contribute bytes (several may form one scalar). Unicode
// escapes encode one scalar. Return the payload and source length.
fn escape(src: &str, line: usize) -> Result<(u32, usize, bool), (usize, String)> {
    let bad = || (line, "invalid Go escape".to_owned());
    let ch = *src.as_bytes().first().ok_or_else(bad)?;
    let (start, end, base, byte) = match ch {
        b'x' => (1, 3, 16, true),
        b'0'..=b'7' => (0, 3, 8, true),
        b'u' => (1, 5, 16, false),
        b'U' => (1, 9, 16, false),
        _ => {
            let code = match ch {
                b'a' => 7, b'b' => 8, b't' => 9, b'n' => 10, b'v' => 11, b'f' => 12, b'r' => 13,
                b'\\' | b'"' | b'\'' => u32::from(ch),
                _ => return Err(bad()),
            };
            return Ok((code, 1, true));
        }
    };
    let n = u32::from_str_radix(src.get(start..end).ok_or_else(bad)?, base).map_err(|_| bad())?;
    if byte && n > 255 { return Err(bad()); }
    Ok((n, end, byte))
}
