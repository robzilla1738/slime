//! Lexer for Blood source files with nested block comments and comment capture.

use crate::common::SourceComment;

/// Token payload emitted by the Blood lexer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokKind {
    /// Identifier or keyword.
    Ident(String),
    /// Integer literal text including optional base prefix and type suffix (e.g. `42u32`, `0xff`).
    Int(String),
    /// Float literal text including optional suffix (e.g. `1.0f32`).
    Float(String),
    /// Double-quoted string literal (raw unescaped contents).
    Str(String),
    /// Literal prefixes and separately lexed interpolation expressions.
    Format(Vec<(String, Vec<Token>)>, String),
    /// Byte string, including non-UTF8 escapes.
    Bytes(Vec<u8>),
    /// Single-quoted char literal (raw contents, e.g. `0`, `\n`).
    Char(String),
    /// Single- or multi-character symbol/operator.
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

/// Output of Blood tokenization.
pub struct LexOutput {
    /// Non-comment tokens ending with `TokKind::Eof`.
    pub tokens: Vec<Token>,
    /// Captured comments in source order.
    pub comments: Vec<SourceComment>,
}

/// Tokenizes Blood source text, preserving comments and rejecting unterminated literals/comments.
pub fn tokenize(src: &str) -> Result<LexOutput, (usize, String)> {
    scan(src, 1, 0).map(|(output,_)| output)
}

// Interpolation terminates at the matching right brace. Nested literals,
// comments and braced expressions use the same scanner as the outer file.
fn scan(src:&str, mut line:usize, depth:usize) -> Result<(LexOutput,usize),(usize,String)> {
    if depth>128 {return Err((line,"interpolation nesting exceeds the reader stack".into()))}
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut braces=0usize;
    let mut tokens = Vec::with_capacity(if depth==0 {src.len()/4} else {8});
    let mut comments = Vec::new();

    while i < bytes.len() {
        let b = bytes[i];
        if b==b'}' && depth>0 && braces==0 { break; }
        if b==b'{' {braces+=1}
        if b==b'}' {braces=braces.saturating_sub(1)}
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
            let is_doc = text.starts_with("///") || text.starts_with("//!");
            comments.push(SourceComment {
                line,
                is_doc,
                text,
                consumed: false,
            });
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            let start_line = line;
            let mut depth = 1usize;
            i += 2;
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
            if depth != 0 {
                return Err((start_line, "unterminated block comment".to_owned()));
            }
            let text = src[start..i].to_owned();
            let is_doc = text.starts_with("/**") && !text.starts_with("/***");
            comments.push(SourceComment {
                line: start_line,
                is_doc,
                text,
                consumed: false,
            });
            continue;
        }
        // A raw identifier also starts with r#. Only the quote after
        // the complete hash run commits us to scanning a raw string.
        if b == b'r' {
            let mut quote = i + 1;
            while bytes.get(quote) == Some(&b'#') {
                quote += 1;
            }
            if bytes.get(quote) == Some(&b'"') {
                let delimiter = format!("\"{}", &src[i + 1..quote]);
                let start = quote + 1;
                let Some(end) = src[start..].find(&delimiter) else {
                    return Err((line, "unterminated raw string literal".to_owned()));
                };
                let text = &src[start..start + end];
                tokens.push(Token {
                    kind: TokKind::Str(text.to_owned()),
                    line,
                });
                line += text.bytes().filter(|&byte| byte == b'\n').count();
                i = start + end + delimiter.len();
                continue;
            }
        }
        let is_bytes = b == b'b' && bytes.get(i + 1) == Some(&b'"');
        if b == b'"' || is_bytes {
            let start_line = line;
            let triple = !is_bytes && bytes[i..].starts_with(b"\"\"\"");
            let width = if triple { 3 } else { 1 };
            i += width + usize::from(is_bytes);
            let mut value = Vec::new();
            let mut expressions=Vec::new();
            while i < bytes.len() {
                if bytes[i] == b'"' && (!triple || bytes[i..].starts_with(b"\"\"\"")) {
                    break;
                }
                if !is_bytes && bytes[i]==b'$' && bytes.get(i+1).is_some_and(|b|b.is_ascii_alphabetic() || matches!(b,b'_'|b'{')) {
                    let prefix=String::from_utf8(std::mem::take(&mut value)).map_err(|_|(line,"invalid UTF-8 text literal".to_string()))?;
                    i+=1;
                    let expr=if bytes[i]==b'{' {
                        i+=1;
                        let (nested,n)=scan(&src[i..],line,depth+1)?;
                        i+=n;
                        if bytes.get(i)!=Some(&b'}') {return Err((line,"unterminated string interpolation".into()))}
                        i+=1;
                        comments.extend(nested.comments);
                        line=nested.tokens.last().map(|t|t.line).unwrap_or(line);
                        nested.tokens
                    }else{
                        let start=i;
                        while i<bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i]==b'_') {i+=1}
                        vec![Token{kind:TokKind::Ident(src[start..i].into()),line}, Token{kind:TokKind::Eof,line}]
                    };
                    expressions.push((prefix,expr));
                    continue;
                }
                let byte = bytes[i];
                i += 1;
                if byte != b'\\' {
                    if byte == b'\n' { line += 1; }
                    value.push(byte);
                    continue;
                }
                let esc = *bytes.get(i).ok_or((line, "unfinished string escape".into()))?;
                i += 1;
                value.push(match esc {
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'0' => 0,
                    b'u' if bytes.get(i) == Some(&b'{') => {
                        let end = src[i..].find('}').map(|len| i + len)
                            .ok_or((line, "unterminated Unicode escape".into()))?;
                        let scalar = u32::from_str_radix(&src[i + 1..end], 16).ok()
                            .and_then(char::from_u32)
                            .ok_or((line, "invalid Unicode scalar".into()))?;
                        value.extend_from_slice(scalar.encode_utf8(&mut [0; 4]).as_bytes());
                        i = end + 1;
                        continue;
                    }
                    b'x' => {
                        let hex = src.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok())
                            .ok_or((line, "expected two hexadecimal digits after byte escape".into()))?;
                        i += 2;
                        hex
                    }
                    other => other,
                });
            }
            if i >= bytes.len() {
                return Err((start_line, "unterminated string literal".to_owned()));
            }
            i += width;
            if triple {
                value = dedent(&value);
            }
            let kind = if is_bytes { TokKind::Bytes(value) } else {
                let tail=String::from_utf8(value).map_err(|_| (line, "invalid UTF-8 text literal".to_owned()))?;
                if expressions.is_empty(){TokKind::Str(tail)} else { TokKind::Format(expressions,tail) }
            };
            tokens.push(Token { kind, line: start_line });
            continue;
        }
        if b == b'\'' {
            let start_line = line;
            i += 1;
            let mut raw = String::new();
            let mut closed = false;
            while i < bytes.len() {
                let c = src[i..].chars().next().unwrap_or('\0');
                if c == '\'' {
                    i += 1;
                    closed = true;
                    break;
                }
                if c == '\\' {
                    raw.push('\\');
                    i += 1;
                    if i >= bytes.len() {
                        break;
                    }
                    let esc = src[i..].chars().next().unwrap_or('\0');
                    raw.push(esc);
                    i += esc.len_utf8();
                } else {
                    if c == '\n' {
                        break;
                    }
                    raw.push(c);
                    i += c.len_utf8();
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
        if b.is_ascii_digit() {
            let start = i;
            let start_line = line;
            let mut is_float = false;
            if b == b'0' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O') {
                i += 2;
                while i < bytes.len() && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                    i += 1;
                }
            } else {
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                    i += 1;
                }
                if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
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
            let suffix_start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let suffix = &src[suffix_start..i];
            if matches!(suffix, "f32" | "f64") {
                is_float = true;
            }
            let text = src[start..i].to_owned();
            tokens.push(Token {
                kind: if is_float {
                    TokKind::Float(text)
                } else {
                    TokKind::Int(text)
                },
                line: start_line,
            });
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            // Keep the raw marker until keyword dispatch has finished. A
            // quoted keyword is an identifier even at the start of a statement.
            if b == b'r' && bytes.get(i + 1) == Some(&b'#')
                && bytes.get(i + 2).is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
            {
                i += 2;
            }
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            tokens.push(Token {
                kind: TokKind::Ident(src[start..i].to_owned()),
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
    Ok((LexOutput { tokens, comments },i))
}

// The first newline and the line containing the closing delimiter
// delimit a block, and its indentation is not part of the value.
fn dedent(bytes: &[u8]) -> Vec<u8> {
    let Some(body) = bytes.strip_prefix(b"\r\n").or_else(|| bytes.strip_prefix(b"\n")) else {
        return bytes.to_vec();
    };
    let Some(last) = body.iter().rposition(|b| *b == b'\n') else { return body.to_vec() };
    let indent = &body[last + 1..];
    if !indent.iter().all(|b| matches!(b, b' ' | b'\t')) { return body.to_vec(); }
    body[..last].split(|b| *b == b'\n')
        .map(|line| line.strip_prefix(indent).unwrap_or(line))
        .collect::<Vec<_>>().join(&b'\n')
}

fn match_sym(rest: &str) -> Option<&'static str> {
    const SYMS: &[&str] = &[
        "<<=", ">>=", "??", "..=", "->", "=>", "..", "::", "==", "!=", "<=", ">=", "&&", "||", "<<", ">>",
        "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
        "(", ")", "{", "}", "[", "]", ",", ";", ":", ".", "@", "#",
        "+", "-", "*", "/", "%", "&", "|", "^", "!", "~", "=", "<", ">", "?",
    ];
    SYMS.iter().copied().find(|s| rest.starts_with(s))
}
