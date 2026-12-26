//! Strict RFC 8259 canonical JSON serializer matching `slime_store_v1_canon_json`.
//!
//! Rejects duplicate object keys (after escape decoding), invalid UTF-8, leading zeros,
//! unescaped control characters, trailing bytes, and nesting depth above 64.

use std::fmt;

const MAX_DEPTH: usize = 64;

/// Errors returned by [`canonicalize_json`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsonCanonError {
    /// Syntax error or invalid UTF-8 / escape sequence.
    InvalidSyntax(String),
    /// Duplicate object key after decoding escapes.
    DuplicateKey(String),
    /// Nesting depth exceeded `64`.
    DepthExceeded,
}

impl fmt::Display for JsonCanonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSyntax(m) => write!(f, "invalid JSON: {m}"),
            Self::DuplicateKey(k) => write!(f, "duplicate JSON key `{k}`"),
            Self::DepthExceeded => write!(f, "JSON nesting depth exceeded {MAX_DEPTH}"),
        }
    }
}

impl std::error::Error for JsonCanonError {}

/// Canonicalizes a UTF-8 JSON document: strips insignificant whitespace and sorts object keys
/// lexicographically by decoded UTF-8 byte order.
pub fn canonicalize_json(input: &str) -> Result<String, JsonCanonError> {
    if input.is_empty() {
        return Err(JsonCanonError::InvalidSyntax("empty input".into()));
    }
    let mut parser = Parser {
        bytes: input.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let mut out = String::with_capacity(input.len());
    parser.parse_value(&mut out)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(JsonCanonError::InvalidSyntax("trailing bytes".into()));
    }
    Ok(out)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonCanonError> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| JsonCanonError::InvalidSyntax("truncated \\u escape".into()))?;
        let mut val = 0u16;
        for &b in slice {
            let d = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a' + 10),
                b'A'..=b'F' => u16::from(b - b'A' + 10),
                _ => return Err(JsonCanonError::InvalidSyntax("invalid hex digit".into())),
            };
            val = (val << 4) | d;
        }
        self.pos += 4;
        Ok(val)
    }

    fn parse_string_decoded(&mut self) -> Result<String, JsonCanonError> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(JsonCanonError::InvalidSyntax("expected string".into()));
        }
        self.pos += 1;
        let mut raw = Vec::new();
        while let Some(&b) = self.bytes.get(self.pos) {
            self.pos += 1;
            if b == b'"' {
                return String::from_utf8(raw)
                    .map_err(|_| JsonCanonError::InvalidSyntax("invalid UTF-8 string".into()));
            }
            if b < 0x20 {
                return Err(JsonCanonError::InvalidSyntax("unescaped control char".into()));
            }
            if b != b'\\' {
                raw.push(b);
                continue;
            }
            let esc = *self
                .bytes
                .get(self.pos)
                .ok_or_else(|| JsonCanonError::InvalidSyntax("truncated escape".into()))?;
            self.pos += 1;
            match esc {
                b'"' | b'\\' | b'/' => raw.push(esc),
                b'b' => raw.push(0x08),
                b'f' => raw.push(0x0c),
                b'n' => raw.push(b'\n'),
                b'r' => raw.push(b'\r'),
                b't' => raw.push(b'\t'),
                b'u' => {
                    let hi = self.parse_hex4()?;
                    let code = if (0xd800..=0xdbff).contains(&hi) {
                        if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                            return Err(JsonCanonError::InvalidSyntax("missing low surrogate".into()));
                        }
                        self.pos += 2;
                        let lo = self.parse_hex4()?;
                        if !(0xdc00..=0xdfff).contains(&lo) {
                            return Err(JsonCanonError::InvalidSyntax("invalid low surrogate".into()));
                        }
                        0x10000 + ((u32::from(hi - 0xd800) << 10) | u32::from(lo - 0xdc00))
                    } else if (0xdc00..=0xdfff).contains(&hi) {
                        return Err(JsonCanonError::InvalidSyntax("unpaired low surrogate".into()));
                    } else {
                        u32::from(hi)
                    };
                    let ch = char::from_u32(code)
                        .ok_or_else(|| JsonCanonError::InvalidSyntax("invalid scalar value".into()))?;
                    let mut enc = [0u8; 4];
                    raw.extend_from_slice(ch.encode_utf8(&mut enc).as_bytes());
                }
                _ => return Err(JsonCanonError::InvalidSyntax("unknown escape".into())),
            }
        }
        Err(JsonCanonError::InvalidSyntax("unterminated string".into()))
    }

    fn parse_value(&mut self, out: &mut String) -> Result<(), JsonCanonError> {
        self.skip_ws();
        let Some(&b) = self.bytes.get(self.pos) else {
            return Err(JsonCanonError::InvalidSyntax("unexpected EOF".into()));
        };
        match b {
            b'"' => {
                let s = self.parse_string_decoded()?;
                write_canon_str(out, &s);
                Ok(())
            }
            b'{' => self.parse_object(out),
            b'[' => self.parse_array(out),
            b't' => self.consume_literal(b"true", out),
            b'f' => self.consume_literal(b"false", out),
            b'n' => self.consume_literal(b"null", out),
            b'-' | b'0'..=b'9' => self.parse_number(out),
            _ => Err(JsonCanonError::InvalidSyntax("unexpected token".into())),
        }
    }

    fn consume_literal(&mut self, lit: &[u8], out: &mut String) -> Result<(), JsonCanonError> {
        if self.bytes.get(self.pos..self.pos + lit.len()) != Some(lit) {
            return Err(JsonCanonError::InvalidSyntax("invalid literal".into()));
        }
        self.pos += lit.len();
        out.push_str(std::str::from_utf8(lit).expect("ASCII literal"));
        Ok(())
    }

    fn parse_object(&mut self, out: &mut String) -> Result<(), JsonCanonError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(JsonCanonError::DepthExceeded);
        }
        self.pos += 1;
        self.skip_ws();
        let mut members: Vec<(String, String)> = Vec::new();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
        } else {
            loop {
                self.skip_ws();
                let key = self.parse_string_decoded()?;
                self.skip_ws();
                if self.bytes.get(self.pos) != Some(&b':') {
                    return Err(JsonCanonError::InvalidSyntax("expected `:`".into()));
                }
                self.pos += 1;
                let mut val = String::new();
                self.parse_value(&mut val)?;
                members.push((key, val));
                self.skip_ws();
                match self.bytes.get(self.pos) {
                    Some(b'}') => {
                        self.pos += 1;
                        break;
                    }
                    Some(b',') => self.pos += 1,
                    _ => return Err(JsonCanonError::InvalidSyntax("expected `,` or `}`".into())),
                }
            }
        }
        members.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        for pair in members.windows(2) {
            if pair[0].0 == pair[1].0 {
                return Err(JsonCanonError::DuplicateKey(pair[0].0.clone()));
            }
        }
        out.push('{');
        for (i, (k, v)) in members.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            write_canon_str(out, k);
            out.push(':');
            out.push_str(v);
        }
        out.push('}');
        self.depth -= 1;
        Ok(())
    }

    fn parse_array(&mut self, out: &mut String) -> Result<(), JsonCanonError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(JsonCanonError::DepthExceeded);
        }
        self.pos += 1;
        self.skip_ws();
        out.push('[');
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            out.push(']');
            self.depth -= 1;
            return Ok(());
        }
        let mut idx = 0usize;
        loop {
            if idx > 0 {
                out.push(',');
            }
            idx += 1;
            self.parse_value(out)?;
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                Some(b',') => self.pos += 1,
                _ => return Err(JsonCanonError::InvalidSyntax("expected `,` or `]`".into())),
            }
        }
        out.push(']');
        self.depth -= 1;
        Ok(())
    }

    fn parse_number(&mut self, out: &mut String) -> Result<(), JsonCanonError> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        match self.bytes.get(self.pos) {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                    return Err(JsonCanonError::InvalidSyntax("leading zero".into()));
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(JsonCanonError::InvalidSyntax("invalid number".into())),
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            if !matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                return Err(JsonCanonError::InvalidSyntax("invalid fraction".into()));
            }
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                return Err(JsonCanonError::InvalidSyntax("invalid exponent".into()));
            }
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).expect("ASCII number");
        out.push_str(s);
        Ok(())
    }
}

fn write_canon_str(out: &mut String, s: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let b = c as u8;
                out.push_str("\\u00");
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xf) as usize] as char);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
