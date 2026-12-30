//! Minimal, strict, recursion-guarded RFC 8259 JSON parser and serializer.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};

const MAX_JSON_DEPTH: usize = 64;

/// Dynamic JSON value supporting LSP 3.17 messages.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    /// JSON `null`.
    Null,
    /// JSON boolean.
    Bool(bool),
    /// JSON number.
    Number(f64),
    /// JSON UTF-8 string.
    String(String),
    /// JSON array.
    Array(Vec<JsonValue>),
    /// JSON object (deterministic key order).
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    /// Constructs an empty JSON object.
    pub fn object() -> Self {
        JsonValue::Object(BTreeMap::new())
    }

    /// Returns a field value if `self` is an object containing `key`.
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(map) => map.get(key),
            _ => None,
        }
    }

    /// Returns string slice if `self` is `JsonValue::String`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns `u64` if `self` is a non-negative integer-valued number.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            JsonValue::Number(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 => {
                Some(*n as u64)
            }
            _ => None,
        }
    }

    /// Returns `usize` if `self` is a non-negative integer-valued number.
    pub fn as_usize(&self) -> Option<usize> {
        self.as_u64().and_then(|v| usize::try_from(v).ok())
    }

    /// Returns slice if `self` is `JsonValue::Array`.
    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    /// Serializes `self` to compact RFC 8259 JSON text.
    pub fn to_json_string(&self) -> String {
        let mut out = String::with_capacity(128);
        self.write_to(&mut out);
        out
    }

    fn write_to(&self, out: &mut String) {
        match self {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(true) => out.push_str("true"),
            JsonValue::Bool(false) => out.push_str("false"),
            JsonValue::Number(n) => {
                if !n.is_finite() {
                    out.push_str("null");
                } else if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
                    let _ = write!(out, "{}", *n as i64);
                } else {
                    let _ = write!(out, "{n}");
                }
            }
            JsonValue::String(s) => write_json_str(out, s),
            JsonValue::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_to(out);
                }
                out.push(']');
            }
            JsonValue::Object(map) => {
                out.push('{');
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json_str(out, k);
                    out.push(':');
                    v.write_to(out);
                }
                out.push('}');
            }
        }
    }
}

/// Errors produced by [`parse_json`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsonError {
    /// Unexpected end of JSON input.
    UnexpectedEof,
    /// Unexpected character or syntax error at byte offset.
    UnexpectedToken {
        /// Byte offset in input.
        pos: usize,
        /// Human-readable reason.
        msg: &'static str,
    },
    /// Maximum nesting depth exceeded.
    DepthExceeded,
    /// Trailing non-whitespace content after root value.
    TrailingData,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JsonError::UnexpectedEof => write!(f, "unexpected end of JSON input"),
            JsonError::UnexpectedToken { pos, msg } => write!(f, "JSON error at byte {pos}: {msg}"),
            JsonError::DepthExceeded => write!(f, "JSON nesting depth limit exceeded"),
            JsonError::TrailingData => write!(f, "unexpected trailing data after JSON value"),
        }
    }
}

impl std::error::Error for JsonError {}

/// Parses an RFC 8259 JSON string into a [`JsonValue`].
pub fn parse_json(input: &str) -> Result<JsonValue, JsonError> {
    let mut p = Parser { input, pos: 0 };
    p.skip_ws();
    let val = p.parse_value(0)?;
    p.skip_ws();
    if p.pos != input.len() {
        return Err(JsonError::TrailingData);
    }
    Ok(val)
}

struct Parser<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while let Some(&b) = self.input.as_bytes().get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.input.as_bytes().get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        if depth > MAX_JSON_DEPTH {
            return Err(JsonError::DepthExceeded);
        }
        self.skip_ws();
        let b = self.peek().ok_or(JsonError::UnexpectedEof)?;
        match b {
            b'n' => {
                self.expect_bytes(b"null")?;
                Ok(JsonValue::Null)
            }
            b't' => {
                self.expect_bytes(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            b'f' => {
                self.expect_bytes(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            b'"' => self.parse_string().map(JsonValue::String),
            b'[' => self.parse_array(depth + 1),
            b'{' => self.parse_object(depth + 1),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(JsonError::UnexpectedToken {
                pos: self.pos,
                msg: "unexpected byte",
            }),
        }
    }

    fn expect_bytes(&mut self, lit: &[u8]) -> Result<(), JsonError> {
        let end = self.pos + lit.len();
        match self.input.as_bytes().get(self.pos..end) {
            Some(s) if s == lit => {
                self.pos = end;
                Ok(())
            }
            Some(_) => Err(JsonError::UnexpectedToken {
                pos: self.pos,
                msg: "invalid literal",
            }),
            None => Err(JsonError::UnexpectedEof),
        }
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        if self.peek() != Some(b'"') {
            return Err(JsonError::UnexpectedToken {
                pos: self.pos,
                msg: "expected '\"'",
            });
        }
        self.pos += 1;
        let mut out = String::new();
        let bytes = self.input.as_bytes();
        while self.pos < bytes.len() {
            // Only ASCII bytes can end a raw run, so both ends are UTF-8
            // boundaries. Never revalidate the remaining document per scalar.
            let start = self.pos;
            self.pos += bytes[start..]
                .iter()
                .position(|&b| matches!(b, b'"' | b'\\' | 0..=0x1f))
                .ok_or(JsonError::UnexpectedEof)?;
            out.push_str(&self.input[start..self.pos]);
            let b = bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = self.peek().ok_or(JsonError::UnexpectedEof)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        let ch = if (0xD800..=0xDBFF).contains(&code) {
                            if bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err(JsonError::UnexpectedToken {
                                    pos: self.pos,
                                    msg: "missing low surrogate",
                                });
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(JsonError::UnexpectedToken {
                                    pos: self.pos,
                                    msg: "invalid low surrogate",
                                });
                            }
                            let combined =
                                0x10000 + (((code - 0xD800) as u32) << 10) + ((low - 0xDC00) as u32);
                            char::from_u32(combined).ok_or(JsonError::UnexpectedToken {
                                pos: self.pos,
                                msg: "invalid Unicode scalar",
                            })?
                        } else {
                            char::from_u32(code as u32).ok_or(JsonError::UnexpectedToken {
                                pos: self.pos,
                                msg: "invalid Unicode escape",
                            })?
                        };
                        out.push(ch);
                    }
                    _ => {
                        return Err(JsonError::UnexpectedToken {
                            pos: self.pos,
                            msg: "invalid escape sequence",
                        });
                    }
                }
            } else {
                return Err(JsonError::UnexpectedToken {
                    pos: self.pos,
                    msg: "unescaped control character",
                });
            }
        }
        Err(JsonError::UnexpectedEof)
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        let slice = self
            .input
            .as_bytes()
            .get(self.pos..self.pos + 4)
            .ok_or(JsonError::UnexpectedEof)?;
        let s = std::str::from_utf8(slice).map_err(|_| JsonError::UnexpectedToken {
            pos: self.pos,
            msg: "invalid hex escape",
        })?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| JsonError::UnexpectedToken {
            pos: self.pos,
            msg: "invalid hex digits",
        })
    }

    fn parse_number(&mut self) -> Result<JsonValue, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(JsonError::UnexpectedToken {
                    pos: self.pos,
                    msg: "invalid number",
                });
            }
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(JsonError::UnexpectedToken {
                    pos: self.pos,
                    msg: "expected digit after '.'",
                });
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(JsonError::UnexpectedToken {
                    pos: self.pos,
                    msg: "expected exponent digit",
                });
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let s = &self.input[start..self.pos];
        let n = s.parse::<f64>().map_err(|_| JsonError::UnexpectedToken {
            pos: start,
            msg: "number parse failed",
        })?;
        if !n.is_finite() {
            return Err(JsonError::UnexpectedToken {
                pos: start,
                msg: "non-finite number",
            });
        }
        Ok(JsonValue::Number(n))
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                None => return Err(JsonError::UnexpectedEof),
                _ => {
                    return Err(JsonError::UnexpectedToken {
                        pos: self.pos,
                        msg: "expected ',' or ']'",
                    });
                }
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.pos += 1; // '{'
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(JsonError::UnexpectedToken {
                    pos: self.pos,
                    msg: "expected ':' after object key",
                });
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(map));
                }
                None => return Err(JsonError::UnexpectedEof),
                _ => {
                    return Err(JsonError::UnexpectedToken {
                        pos: self.pos,
                        msg: "expected ',' or '}'",
                    });
                }
            }
        }
    }
}

fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Constructs a [`JsonValue::Object`] from key/value pairs using a shared non-generic helper.
pub fn obj<const N: usize>(pairs: [(&str, JsonValue); N]) -> JsonValue {
    obj_from_vec(pairs.into())
}

fn obj_from_vec(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    let mut map = BTreeMap::new();
    for (k, v) in pairs {
        map.insert(k.to_string(), v);
    }
    JsonValue::Object(map)
}

/// Out-of-line builder for JSON objects to avoid repeated per-field insertion/drop glue.
#[derive(Default)]
pub struct ObjBuilder(BTreeMap<String, JsonValue>);

impl ObjBuilder {
    /// Creates an empty object builder.
    pub fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Inserts a JSON value under `key`.
    #[inline(never)]
    pub fn val(mut self, key: &str, value: JsonValue) -> Self {
        self.0.insert(key.to_owned(), value);
        self
    }

    /// Inserts a string value under `key`.
    #[inline(never)]
    pub fn str(self, key: &str, value: String) -> Self {
        self.val(key, JsonValue::String(value))
    }

    /// Inserts a `&str` value under `key`.
    #[inline(never)]
    pub fn s(self, key: &str, value: &str) -> Self {
        self.val(key, JsonValue::String(value.to_owned()))
    }

    /// Inserts an optional string (`null` when `None`) under `key`.
    #[inline(never)]
    pub fn opt(self, key: &str, value: Option<String>) -> Self {
        self.val(key, value.map_or(JsonValue::Null, JsonValue::String))
    }

    /// Inserts a boolean under `key`.
    #[inline(never)]
    pub fn b(self, key: &str, value: bool) -> Self {
        self.val(key, JsonValue::Bool(value))
    }

    /// Inserts a number under `key`.
    #[inline(never)]
    pub fn n(self, key: &str, value: f64) -> Self {
        self.val(key, JsonValue::Number(value))
    }

    /// Inserts a string array under `key`.
    #[inline(never)]
    pub fn strs(self, key: &str, values: Vec<String>) -> Self {
        self.val(
            key,
            JsonValue::Array(values.into_iter().map(JsonValue::String).collect()),
        )
    }

    /// Finalizes the object.
    pub fn build(self) -> JsonValue {
        JsonValue::Object(self.0)
    }
}
