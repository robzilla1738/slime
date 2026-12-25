//! Strict JSON envelope, CSV batch, and request-target parsing backed by Slime FFI validation.

use std::fmt::Write as _;

use slime_net::sha256;

use crate::slime_ffi;

pub const MAX_ROWS: usize = 256;
pub const MAX_LINE_CHARS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub status: u16,
    pub reason: &'static str,
    pub error: &'static str,
}

impl Problem {
    pub const fn new(status: u16, error: &'static str) -> Self {
        let reason = match status {
            400 => "Bad Request",
            404 => "Not Found",
            409 => "Conflict",
            413 => "Payload Too Large",
            415 => "Unsupported Media Type",
            422 => "Unprocessable Entity",
            429 => "Too Many Requests",
            431 => "Request Header Fields Too Large",
            503 => "Service Unavailable",
            504 => "Gateway Timeout",
            _ => "Error",
        };
        Self {
            status,
            reason,
            error,
        }
    }

    pub fn json_body(&self) -> Vec<u8> {
        format!("{{\"error\":\"{}\"}}", self.error).into_bytes()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportRequest {
    pub req_id: String,
    pub rows: Vec<(u64, i64)>,
    pub payload_hash: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookupTarget {
    Order(String),
    Request(String),
}

/// Parses `GET /orders/<u64>` or `GET /requests/<req_id>`, canonicalizing order IDs.
pub fn parse_lookup_target(path: &str) -> Result<LookupTarget, Problem> {
    let mut parts = path.split('/');
    if parts.next() != Some("") {
        return Err(Problem::new(404, "not_found"));
    }
    let Some(resource) = parts.next() else {
        return Err(Problem::new(404, "not_found"));
    };
    let Some(id) = parts.next() else {
        return Err(Problem::new(404, "not_found"));
    };
    if id.is_empty() || parts.next().is_some() {
        return Err(Problem::new(404, "not_found"));
    }
    match resource {
        "requests" if slime_ffi::is_valid_req_id(id.as_bytes()) => {
            Ok(LookupTarget::Request(id.to_owned()))
        }
        "orders" if id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()) => {
            let parsed = id
                .parse::<u64>()
                .map_err(|_| Problem::new(404, "not_found"))?;
            Ok(LookupTarget::Order(parsed.to_string()))
        }
        _ => Err(Problem::new(404, "not_found")),
    }
}

/// Checks `Content-Type` media type is `application/json` (ignoring optional parameters).
pub fn is_json_content_type(header: Option<&str>) -> bool {
    let Some(raw) = header else {
        return false;
    };
    let media = raw.split(';').next().unwrap_or("").trim();
    media.eq_ignore_ascii_case("application/json")
}

/// Parses one strict UTF-8 JSON object with exact keys `req_id` and `csv` (both strings),
/// validates every CSV row via compiled Slime, and computes the canonical SHA-256 digest.
pub fn parse_import_body(bytes: &[u8]) -> Result<ImportRequest, Problem> {
    let text = std::str::from_utf8(bytes).map_err(|_| Problem::new(400, "invalid_json"))?;
    let (req_id, csv) = parse_envelope(text).map_err(|_| Problem::new(400, "invalid_json"))?;
    if !slime_ffi::is_valid_req_id(req_id.as_bytes()) {
        return Err(Problem::new(400, "invalid_req_id"));
    }
    let body = csv.strip_suffix('\n').unwrap_or(&csv);
    if body.is_empty() {
        return Err(Problem::new(400, "invalid_row_count"));
    }

    let mut rows = Vec::new();
    let mut normalized = String::new();
    let mut offset = 0u64;
    for (idx, line) in body.split('\n').enumerate() {
        if idx >= MAX_ROWS {
            return Err(Problem::new(400, "invalid_row_count"));
        }
        if line.chars().count() > MAX_LINE_CHARS {
            return Err(Problem::new(400, "invalid_csv"));
        }
        let (id, cents) = slime_ffi::parse_order_line(line.as_bytes(), (idx + 1) as u64, offset)
            .map_err(|_| Problem::new(400, "invalid_csv"))?;
        rows.push((id, cents));
        let _ = writeln!(normalized, "{id},{cents}");
        offset = offset.saturating_add(line.len() as u64 + 1);
    }

    let payload_hash = sha256(normalized.as_bytes());
    Ok(ImportRequest {
        req_id,
        rows,
        payload_hash,
    })
}

fn parse_envelope(input: &str) -> Result<(String, String), ()> {
    let mut cur = JsonCursor::new(input);
    cur.skip_ws();
    cur.expect_byte(b'{')?;
    cur.skip_ws();
    let k1 = cur.parse_string()?;
    cur.skip_ws();
    cur.expect_byte(b':')?;
    cur.skip_ws();
    let v1 = cur.parse_string()?;
    cur.skip_ws();
    cur.expect_byte(b',')?;
    cur.skip_ws();
    let k2 = cur.parse_string()?;
    cur.skip_ws();
    cur.expect_byte(b':')?;
    cur.skip_ws();
    let v2 = cur.parse_string()?;
    cur.skip_ws();
    cur.expect_byte(b'}')?;
    cur.skip_ws();
    if !cur.is_eof() {
        return Err(());
    }
    match (k1.as_str(), k2.as_str()) {
        ("req_id", "csv") => Ok((v1, v2)),
        ("csv", "req_id") => Ok((v2, v1)),
        _ => Err(()),
    }
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos == self.bytes.len()
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), ()> {
        if self.bytes.get(self.pos) == Some(&expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(())
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, ()> {
        let slice = self.bytes.get(self.pos..self.pos + 4).ok_or(())?;
        let s = std::str::from_utf8(slice).map_err(|_| ())?;
        let val = u16::from_str_radix(s, 16).map_err(|_| ())?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, ()> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b < 0x20 {
                return Err(());
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos).ok_or(())?;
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
                        if (0xd800..=0xdbff).contains(&code) {
                            self.expect_byte(b'\\')?;
                            self.expect_byte(b'u')?;
                            let low = self.parse_hex4()?;
                            if !(0xdc00..=0xdfff).contains(&low) {
                                return Err(());
                            }
                            let scalar = 0x10000
                                + ((u32::from(code - 0xd800) << 10) | u32::from(low - 0xdc00));
                            out.push(char::from_u32(scalar).ok_or(())?);
                        } else if (0xdc00..=0xdfff).contains(&code) {
                            return Err(());
                        } else {
                            out.push(char::from_u32(u32::from(code)).ok_or(())?);
                        }
                    }
                    _ => return Err(()),
                }
            } else {
                let tail = std::str::from_utf8(&self.bytes[self.pos..]).map_err(|_| ())?;
                let ch = tail.chars().next().ok_or(())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(())
    }
}
