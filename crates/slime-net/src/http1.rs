//! Zero-copy-friendly HTTP/1.1 parser/serializer with strict bounds, chunked coding,
//! keep-alive pooling, deadline enforcement, and linear `Reply` obligation tracking.

use alloc::borrow::ToOwned;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicUsize, Ordering};
use core::time::Duration;
#[cfg(feature = "std")]
use std::time::Instant;

/// Configuration limits protecting HTTP/1.1 endpoints against DoS and runaway buffers.
#[derive(Clone, Copy, Debug)]
pub struct Http1Config {
    /// Maximum number of header lines per message.
    pub max_headers: usize,
    /// Maximum total bytes in the request/status line + header block.
    pub max_header_bytes: usize,
    /// Maximum payload body size in bytes.
    pub max_body_bytes: usize,
    /// Per-request read/write deadline.
    pub deadline: Duration,
    /// Maximum idle keep-alive connections retained per pool.
    pub max_pool_idle: usize,
}

impl Default for Http1Config {
    fn default() -> Self {
        Self {
            max_headers: 64,
            max_header_bytes: 16 * 1024,
            max_body_bytes: 16 * 1024 * 1024,
            deadline: Duration::from_secs(30),
            max_pool_idle: 32,
        }
    }
}

/// HTTP/1.1 parsing and framing errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Http1Error {
    /// Incomplete message — caller should read more bytes.
    Incomplete,
    /// Syntax error in request/status line or header field.
    Malformed(&'static str),
    /// Header count or header bytes exceeded configured cap.
    HeaderLimit,
    /// Body size exceeded configured cap.
    BodyLimit,
    /// Deadline expired before operation completed.
    DeadlineExceeded,
}

impl fmt::Display for Http1Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Incomplete => write!(f, "incomplete HTTP/1.1 message"),
            Self::Malformed(msg) => write!(f, "malformed HTTP/1.1 message: {msg}"),
            Self::HeaderLimit => write!(f, "HTTP/1.1 header limit exceeded"),
            Self::BodyLimit => write!(f, "HTTP/1.1 body limit exceeded"),
            Self::DeadlineExceeded => write!(f, "HTTP/1.1 deadline exceeded"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for Http1Error {}

/// Zero-copy borrowed HTTP/1.1 request view referencing the caller's read buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Http1Request<'a> {
    /// HTTP method (e.g. `GET`, `POST`).
    pub method: &'a str,
    /// Request target path/query.
    pub target: &'a str,
    /// Protocol version token (`HTTP/1.1` or `HTTP/1.0`).
    pub version: &'a str,
    /// Borrowed header pairs `(name, value)`.
    pub headers: Vec<(&'a str, &'a str)>,
    /// Decoded or borrowed body bytes.
    pub body: Vec<u8>,
    /// True if connection should remain open for keep-alive reuse.
    pub keep_alive: bool,
    /// True if the request body used `Transfer-Encoding: chunked`.
    pub chunked: bool,
    /// Total bytes consumed from the input buffer.
    pub consumed: usize,
}

impl<'a> Http1Request<'a> {
    /// Case-insensitive header lookup.
    pub fn header(&self, name: &str) -> Option<&'a str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| *v)
    }

    /// Returns `true` if the HTTP/1.1 client sent `Expect: 100-continue`.
    pub fn expects_continue(&self) -> bool {
        self.version == "HTTP/1.1"
            && self
                .headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("expect") && v.eq_ignore_ascii_case("100-continue"))
    }

    /// Returns `true` if the message carries a non-empty ASCII `Host` header (RFC 9110 §7.2).
    pub fn has_host(&self) -> bool {
        self.header("host")
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b > 0x20 && b < 0x7f))
    }

    /// Parse one HTTP/1.1 request from `buf` under `cfg` and optional `started_at`.
    #[cfg(feature = "std")]
    pub fn parse(
        buf: &'a [u8],
        cfg: &Http1Config,
        started_at: Option<Instant>,
    ) -> Result<Self, Http1Error> {
        check_deadline(started_at, cfg.deadline)?;
        Self::parse_inner(buf, cfg)
    }

    /// Parse one HTTP/1.1 request with a deterministic monotonic nanosecond clock
    /// (`elapsed_ns` since request start compared against `cfg.deadline`).
    pub fn parse_with_elapsed_ns(
        buf: &'a [u8],
        cfg: &Http1Config,
        elapsed_ns: u64,
    ) -> Result<Self, Http1Error> {
        if u128::from(elapsed_ns) > cfg.deadline.as_nanos() {
            return Err(Http1Error::DeadlineExceeded);
        }
        Self::parse_inner(buf, cfg)
    }

    fn parse_inner(buf: &'a [u8], cfg: &Http1Config) -> Result<Self, Http1Error> {
        let Some(head_end) = find_crlf_crlf(buf) else {
            if buf.len() > cfg.max_header_bytes {
                return Err(Http1Error::HeaderLimit);
            }
            return Err(Http1Error::Incomplete);
        };
        if head_end > cfg.max_header_bytes {
            return Err(Http1Error::HeaderLimit);
        }
        let head = core::str::from_utf8(&buf[..head_end])
            .map_err(|_| Http1Error::Malformed("non-UTF8 header bytes"))?;
        let mut lines = head.split("\r\n");
        let req_line = lines.next().ok_or(Http1Error::Malformed("missing request line"))?;
        if has_ctl_or_nul(req_line) {
            return Err(Http1Error::Malformed("control byte in request line"));
        }
        let mut parts = req_line.split(' ');
        let method = parts
            .next()
            .filter(|s| is_valid_header_name(s))
            .ok_or(Http1Error::Malformed("bad method"))?;
        let target = parts
            .next()
            .filter(|s| !s.is_empty() && !s.bytes().any(|b| b <= 0x20 || b == 0x7f))
            .ok_or(Http1Error::Malformed("bad target"))?;
        let version = parts.next().ok_or(Http1Error::Malformed("missing version"))?;
        if parts.next().is_some() || !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
            return Err(Http1Error::Malformed("invalid HTTP version"));
        }

        let mut headers = Vec::new();
        headers
            .try_reserve(cfg.max_headers.min(16))
            .map_err(|_| Http1Error::HeaderLimit)?;
        let mut content_length: Option<usize> = None;
        let mut saw_te = false;
        let mut chunked = false;
        let mut saw_host = false;
        let mut keep_alive = version == "HTTP/1.1";

        for line in lines {
            if has_ctl_or_nul(line) {
                return Err(Http1Error::Malformed("control byte in header line"));
            }
            if headers.len() >= cfg.max_headers {
                return Err(Http1Error::HeaderLimit);
            }
            let (name, raw_val) = line
                .split_once(':')
                .ok_or(Http1Error::Malformed("header missing ':'"))?;
            if !is_valid_header_name(name) {
                return Err(Http1Error::Malformed("invalid header name"));
            }
            let val = trim_ows(raw_val);
            match name.len() {
                4 if name.eq_ignore_ascii_case("host") => {
                    if saw_host {
                        return Err(Http1Error::Malformed("duplicate Host header"));
                    }
                    saw_host = true;
                }
                10 if name.eq_ignore_ascii_case("connection") => {
                    for tok in val.split(',').map(trim_ows) {
                        if tok.eq_ignore_ascii_case("close") {
                            keep_alive = false;
                        } else if tok.eq_ignore_ascii_case("keep-alive") {
                            keep_alive = true;
                        }
                    }
                }
                14 if name.eq_ignore_ascii_case("content-length") => {
                    if content_length.is_some() {
                        return Err(Http1Error::Malformed("duplicate Content-Length"));
                    }
                    let parsed = parse_strict_decimal(val)
                        .ok_or(Http1Error::Malformed("invalid Content-Length"))?;
                    if parsed > cfg.max_body_bytes {
                        return Err(Http1Error::BodyLimit);
                    }
                    content_length = Some(parsed);
                }
                17 if name.eq_ignore_ascii_case("transfer-encoding") => {
                    saw_te = true;
                    parse_transfer_encoding(val, &mut chunked)?;
                }
                _ => {}
            }
            if headers.len() == headers.capacity() {
                headers
                    .try_reserve(8.min(cfg.max_headers - headers.len()))
                    .map_err(|_| Http1Error::HeaderLimit)?;
            }
            headers.push((name, val));
        }
        if saw_te && content_length.is_some() {
            return Err(Http1Error::Malformed("both Transfer-Encoding and Content-Length"));
        }

        let body_start = head_end.checked_add(4).ok_or(Http1Error::HeaderLimit)?;
        let (body, consumed) = if chunked {
            let (decoded, used) = decode_chunked(&buf[body_start..], cfg.max_body_bytes)?;
            (
                decoded,
                body_start.checked_add(used).ok_or(Http1Error::BodyLimit)?,
            )
        } else if let Some(len) = content_length {
            let end = body_start.checked_add(len).ok_or(Http1Error::BodyLimit)?;
            if buf.len() < end {
                return Err(Http1Error::Incomplete);
            }
            (try_clone_slice(&buf[body_start..end]).ok_or(Http1Error::BodyLimit)?, end)
        } else {
            (Vec::new(), body_start)
        };

        Ok(Self {
            method,
            target,
            version,
            headers,
            body,
            keep_alive,
            chunked,
            consumed,
        })
    }
}

/// Owned HTTP/1.1 response ready to serialize to wire bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Http1Response {
    /// Numeric HTTP status code (e.g. `200`, `404`, `503`).
    pub status: u16,
    /// Reason phrase.
    pub reason: String,
    /// Header pairs.
    pub headers: Vec<(String, String)>,
    /// Response body bytes.
    pub body: Vec<u8>,
    /// Emit `Transfer-Encoding: chunked` instead of `Content-Length`.
    pub chunked: bool,
    /// Keep connection alive after sending.
    pub keep_alive: bool,
}

impl Http1Response {
    /// Construct a standard response.
    pub fn new(status: u16, reason: impl Into<String>, body: Vec<u8>) -> Self {
        Self {
            status,
            reason: reason.into(),
            headers: Vec::new(),
            body,
            chunked: false,
            keep_alive: true,
        }
    }

    /// Returns the wire bytes for an interim `HTTP/1.1 100 Continue` response.
    pub fn continue_100() -> Vec<u8> {
        b"HTTP/1.1 100 Continue\r\n\r\n".to_vec()
    }

    /// Encode this response as HTTP/1.1 wire bytes, rejecting CRLF/CTL injection.
    pub fn encode_checked(&self) -> Result<Vec<u8>, Http1Error> {
        if !(100..=599).contains(&self.status) || has_ctl_or_nul(&self.reason) {
            return Err(Http1Error::Malformed("invalid response status or reason"));
        }
        for (k, v) in &self.headers {
            if !is_valid_header_name(k) || has_ctl_or_nul(v) {
                return Err(Http1Error::Malformed("invalid response header"));
            }
            if k.eq_ignore_ascii_case("content-length")
                || k.eq_ignore_ascii_case("transfer-encoding")
            {
                return Err(Http1Error::Malformed("caller-supplied framing header"));
            }
        }
        let mut out = Vec::new();
        self.encode_into_fallible(&mut out)?;
        Ok(out)
    }

    /// Encode this response as HTTP/1.1 wire bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut est = 64usize
            .saturating_add(self.reason.len())
            .saturating_add(self.body.len());
        for (k, v) in &self.headers {
            est = est.saturating_add(k.len()).saturating_add(v.len()).saturating_add(4);
        }
        let mut out = Vec::with_capacity(est);
        out.extend_from_slice(b"HTTP/1.1 ");
        push_radix(&mut out, usize::from(self.status), 10);
        out.push(b' ');
        out.extend_from_slice(self.reason.as_bytes());
        out.extend_from_slice(b"\r\n");
        for (k, v) in &self.headers {
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(b": ");
            out.extend_from_slice(v.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        if self.chunked {
            out.extend_from_slice(b"Transfer-Encoding: chunked\r\n");
        } else {
            out.extend_from_slice(b"Content-Length: ");
            push_radix(&mut out, self.body.len(), 10);
            out.extend_from_slice(b"\r\n");
        }
        if !self.keep_alive {
            out.extend_from_slice(b"Connection: close\r\n");
        }
        out.extend_from_slice(b"\r\n");
        if self.chunked {
            encode_chunked_into(&self.body, 16 * 1024, &mut out);
        } else {
            out.extend_from_slice(&self.body);
        }
        out
    }

    fn encode_into_fallible(&self, out: &mut Vec<u8>) -> Result<(), Http1Error> {
        let mut est = 64usize
            .checked_add(self.reason.len())
            .and_then(|n| n.checked_add(self.body.len()))
            .ok_or(Http1Error::BodyLimit)?;
        for (k, v) in &self.headers {
            est = est
                .checked_add(k.len())
                .and_then(|n| n.checked_add(v.len()))
                .and_then(|n| n.checked_add(4))
                .ok_or(Http1Error::BodyLimit)?;
        }
        out.try_reserve(est).map_err(|_| Http1Error::BodyLimit)?;
        let push_bytes = |dst: &mut Vec<u8>, bytes: &[u8]| -> Result<(), Http1Error> {
            dst.try_reserve(bytes.len()).map_err(|_| Http1Error::BodyLimit)?;
            dst.extend_from_slice(bytes);
            Ok(())
        };
        let mut num = [0u8; 64];
        push_bytes(out, b"HTTP/1.1 ")?;
        push_bytes(out, format_radix(&mut num, usize::from(self.status), 10))?;
        push_bytes(out, b" ")?;
        push_bytes(out, self.reason.as_bytes())?;
        push_bytes(out, b"\r\n")?;
        for (k, v) in &self.headers {
            push_bytes(out, k.as_bytes())?;
            push_bytes(out, b": ")?;
            push_bytes(out, v.as_bytes())?;
            push_bytes(out, b"\r\n")?;
        }
        if self.chunked {
            push_bytes(out, b"Transfer-Encoding: chunked\r\n")?;
        } else {
            push_bytes(out, b"Content-Length: ")?;
            push_bytes(out, format_radix(&mut num, self.body.len(), 10))?;
            push_bytes(out, b"\r\n")?;
        }
        if !self.keep_alive {
            push_bytes(out, b"Connection: close\r\n")?;
        }
        push_bytes(out, b"\r\n")?;
        if self.chunked {
            for chunk in self.body.chunks(16 * 1024) {
                push_bytes(out, format_radix(&mut num, chunk.len(), 16))?;
                push_bytes(out, b"\r\n")?;
                push_bytes(out, chunk)?;
                push_bytes(out, b"\r\n")?;
            }
            push_bytes(out, b"0\r\n\r\n")?;
        } else {
            push_bytes(out, &self.body)?;
        }
        Ok(())
    }

    /// Parse an HTTP/1.1 response from `buf` (returns `Incomplete` until framed end).
    pub fn parse(buf: &[u8], cfg: &Http1Config) -> Result<(Self, usize), Http1Error> {
        Self::parse_with_eof(buf, cfg, false)
    }

    /// Parse an HTTP/1.1 response from `buf`, accepting EOF-delimited bodies when `eof` is true.
    /// Truncated `Content-Length` or `chunked` bodies are rejected as `Malformed` at EOF.
    pub fn parse_with_eof(buf: &[u8], cfg: &Http1Config, eof: bool) -> Result<(Self, usize), Http1Error> {
        Self::parse_for_request(buf, cfg, false, eof)
    }

    /// Parse an HTTP/1.1 response for either a `HEAD` request (RFC 9112 §6.3 rule 1: no body)
    /// or a normal request, optionally treating EOF as the end of close-delimited bodies.
    pub fn parse_for_request(
        buf: &[u8],
        cfg: &Http1Config,
        is_head: bool,
        eof: bool,
    ) -> Result<(Self, usize), Http1Error> {
        let Some(head_end) = find_crlf_crlf(buf) else {
            if buf.len() > cfg.max_header_bytes {
                return Err(Http1Error::HeaderLimit);
            }
            return Err(if eof {
                Http1Error::Malformed("truncated response headers")
            } else {
                Http1Error::Incomplete
            });
        };
        if head_end > cfg.max_header_bytes {
            return Err(Http1Error::HeaderLimit);
        }
        let head = core::str::from_utf8(&buf[..head_end])
            .map_err(|_| Http1Error::Malformed("non-UTF8 status headers"))?;
        let mut lines = head.split("\r\n");
        let status_line = lines.next().ok_or(Http1Error::Malformed("missing status line"))?;
        if has_ctl_or_nul(status_line) {
            return Err(Http1Error::Malformed("control byte in status line"));
        }
        let mut sp = status_line.splitn(3, ' ');
        let ver = sp.next().ok_or(Http1Error::Malformed("missing version"))?;
        if !matches!(ver, "HTTP/1.1" | "HTTP/1.0") {
            return Err(Http1Error::Malformed("invalid response version"));
        }
        let status = sp
            .next()
            .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|&c| (100..=599).contains(&c))
            .ok_or(Http1Error::Malformed("invalid status code"))?;
        let reason = try_string_from_str(sp.next().unwrap_or("")).ok_or(Http1Error::HeaderLimit)?;

        let mut headers = Vec::new();
        headers
            .try_reserve(cfg.max_headers.min(16))
            .map_err(|_| Http1Error::HeaderLimit)?;
        let mut content_length = None;
        let mut saw_te = false;
        let mut chunked = false;
        let mut keep_alive = ver == "HTTP/1.1";
        for line in lines {
            if has_ctl_or_nul(line) {
                return Err(Http1Error::Malformed("control byte in response header"));
            }
            if headers.len() >= cfg.max_headers {
                return Err(Http1Error::HeaderLimit);
            }
            let (k, v) = line.split_once(':').ok_or(Http1Error::Malformed("header missing ':'"))?;
            if !is_valid_header_name(k) {
                return Err(Http1Error::Malformed("invalid header name"));
            }
            let val = trim_ows(v);
            match k.len() {
                10 if k.eq_ignore_ascii_case("connection")
                    && val.split(',').any(|t| trim_ows(t).eq_ignore_ascii_case("close")) =>
                {
                    keep_alive = false;
                }
                14 if k.eq_ignore_ascii_case("content-length") => {
                    if content_length.is_some() {
                        return Err(Http1Error::Malformed("duplicate Content-Length"));
                    }
                    let n = parse_strict_decimal(val)
                        .ok_or(Http1Error::Malformed("bad Content-Length"))?;
                    if !is_head && n > cfg.max_body_bytes {
                        return Err(Http1Error::BodyLimit);
                    }
                    content_length = Some(n);
                }
                17 if k.eq_ignore_ascii_case("transfer-encoding") => {
                    saw_te = true;
                    parse_transfer_encoding(val, &mut chunked)?;
                }
                _ => {}
            }
            let k_owned = try_string_from_str(k).ok_or(Http1Error::HeaderLimit)?;
            let v_owned = try_string_from_str(val).ok_or(Http1Error::HeaderLimit)?;
            if headers.len() == headers.capacity() {
                headers
                    .try_reserve(8.min(cfg.max_headers - headers.len()))
                    .map_err(|_| Http1Error::HeaderLimit)?;
            }
            headers.push((k_owned, v_owned));
        }
        if saw_te && content_length.is_some() {
            return Err(Http1Error::Malformed("both Transfer-Encoding and Content-Length"));
        }
        let body_start = head_end.checked_add(4).ok_or(Http1Error::HeaderLimit)?;
        let (body, consumed) = if is_head || matches!(status, 100..=199 | 204 | 304) {
            // RFC 9112 §6.3 rule 1: HEAD and 1xx/204/304 responses never carry a message body.
            if status == 101 {
                keep_alive = false;
            }
            (Vec::new(), body_start)
        } else if chunked {
            match decode_chunked_with_limits(
                &buf[body_start..],
                cfg.max_body_bytes,
                cfg.max_headers,
                cfg.max_header_bytes,
            ) {
                Ok((b, used)) => (b, body_start.checked_add(used).ok_or(Http1Error::BodyLimit)?),
                Err(Http1Error::Incomplete) if eof => {
                    return Err(Http1Error::Malformed("truncated chunked body"));
                }
                Err(e) => return Err(e),
            }
        } else if let Some(n) = content_length {
            let end = body_start.checked_add(n).ok_or(Http1Error::BodyLimit)?;
            if buf.len() < end {
                return Err(if eof {
                    Http1Error::Malformed("truncated Content-Length body")
                } else {
                    Http1Error::Incomplete
                });
            }
            (try_clone_slice(&buf[body_start..end]).ok_or(Http1Error::BodyLimit)?, end)
        } else if eof {
            keep_alive = false;
            let body = &buf[body_start..];
            if body.len() > cfg.max_body_bytes {
                return Err(Http1Error::BodyLimit);
            }
            (try_clone_slice(body).ok_or(Http1Error::BodyLimit)?, buf.len())
        } else {
            return Err(Http1Error::Incomplete);
        };
        Ok((
            Self {
                status,
                reason,
                headers,
                body,
                chunked,
                keep_alive,
            },
            consumed,
        ))
    }
}

/// Encode `payload` using RFC 9112 chunked transfer coding with chunks up to `chunk_size`.
pub fn encode_chunked(payload: &[u8], chunk_size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len().saturating_add(32));
    encode_chunked_into(payload, chunk_size, &mut out);
    out
}

fn encode_chunked_into(payload: &[u8], chunk_size: usize, out: &mut Vec<u8>) {
    let step = chunk_size.max(1);
    for chunk in payload.chunks(step) {
        push_radix(out, chunk.len(), 16);
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
}

/// Decode chunked transfer coding from `input`, returning `(body, bytes_consumed)`.
pub fn decode_chunked(input: &[u8], max_body_bytes: usize) -> Result<(Vec<u8>, usize), Http1Error> {
    let d = Http1Config::default();
    decode_chunked_with_limits(input, max_body_bytes, d.max_headers, d.max_header_bytes)
}

/// Decode chunked transfer coding with explicit body and RFC 9112 trailer header limits.
pub fn decode_chunked_with_limits(
    input: &[u8],
    max_body_bytes: usize,
    max_headers: usize,
    max_header_bytes: usize,
) -> Result<(Vec<u8>, usize), Http1Error> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    loop {
        let Some(crlf) = find_crlf(&input[pos..]) else {
            return Err(Http1Error::Incomplete);
        };
        let size_line = core::str::from_utf8(&input[pos..pos + crlf])
            .map_err(|_| Http1Error::Malformed("non-UTF8 chunk size"))?;
        if has_ctl_or_nul(size_line) {
            return Err(Http1Error::Malformed("control byte in chunk size line"));
        }
        let hex = match size_line.split_once(';') {
            Some((sz, _)) => trim_end_ows(sz),
            None => size_line,
        };
        let size =
            parse_strict_hex(hex).ok_or(Http1Error::Malformed("invalid hex chunk size"))?;
        pos += crlf + 2;
        if size == 0 {
            let mut trailer_count = 0usize;
            let mut trailer_bytes = 0usize;
            loop {
                let Some(line_end) = find_crlf(&input[pos..]) else {
                    if input.len().saturating_sub(pos) > max_header_bytes.saturating_sub(trailer_bytes) {
                        return Err(Http1Error::HeaderLimit);
                    }
                    return Err(Http1Error::Incomplete);
                };
                if line_end == 0 {
                    return Ok((out, pos + 2));
                }
                trailer_count = trailer_count
                    .checked_add(1)
                    .ok_or(Http1Error::HeaderLimit)?;
                trailer_bytes = trailer_bytes
                    .checked_add(line_end + 2)
                    .ok_or(Http1Error::HeaderLimit)?;
                if trailer_count > max_headers || trailer_bytes > max_header_bytes {
                    return Err(Http1Error::HeaderLimit);
                }
                let line = core::str::from_utf8(&input[pos..pos + line_end])
                    .map_err(|_| Http1Error::Malformed("non-UTF8 chunk trailer"))?;
                if has_ctl_or_nul(line) {
                    return Err(Http1Error::Malformed("control byte in chunk trailer"));
                }
                let (k, _) = line
                    .split_once(':')
                    .ok_or(Http1Error::Malformed("chunk trailer missing ':'"))?;
                if !is_valid_header_name(k) {
                    return Err(Http1Error::Malformed("invalid chunk trailer name"));
                }
                pos += line_end + 2;
            }
        }
        if out.len().checked_add(size).map_or(true, |n| n > max_body_bytes) {
            return Err(Http1Error::BodyLimit);
        }
        let end = pos.checked_add(size).and_then(|v| v.checked_add(2)).ok_or(Http1Error::BodyLimit)?;
        if input.len() < end {
            return Err(Http1Error::Incomplete);
        }
        let chunk = &input[pos..pos + size];
        out.try_reserve(chunk.len()).map_err(|_| Http1Error::BodyLimit)?;
        out.extend_from_slice(chunk);
        if &input[pos + size..pos + size + 2] != b"\r\n" {
            return Err(Http1Error::Malformed("chunk missing trailing CRLF"));
        }
        pos = end;
    }
}

/// Outcome recorded when a linear [`Reply`] obligation is satisfied or cancelled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyStatus {
    /// Handler called `respond(...)` normally.
    Responded(u16),
    /// Task cancellation triggered `abort_on_cancel()` (`503 Service Unavailable`).
    Aborted503,
    /// `Reply` was dropped without calling `respond` or `abort_on_cancel` (contract violation).
    DroppedUnconsumed,
}

/// Linear response obligation handle enforcing that every HTTP request receives a reply.
pub struct Reply {
    consumed: bool,
    sink: Vec<u8>,
    violations: Option<Arc<AtomicUsize>>,
    status: ReplyStatus,
}

impl Reply {
    /// Create a new unconsumed `Reply` obligation (optionally tracking leaked drops).
    pub fn new(violations: Option<Arc<AtomicUsize>>) -> Self {
        Self {
            consumed: false,
            sink: Vec::new(),
            violations,
            status: ReplyStatus::DroppedUnconsumed,
        }
    }

    /// Consume this `Reply` by encoding `response` into the outbound buffer.
    pub fn respond(mut self, response: &Http1Response) -> Vec<u8> {
        self.consumed = true;
        self.status = ReplyStatus::Responded(response.status);
        self.sink = response.encode();
        core::mem::take(&mut self.sink)
    }

    /// Satisfy the obligation on task cancellation by emitting `503 Service Unavailable`.
    pub fn abort_on_cancel(mut self) -> Vec<u8> {
        self.consumed = true;
        self.status = ReplyStatus::Aborted503;
        let mut resp = Http1Response::new(503, "Service Unavailable", b"cancelled".to_vec());
        resp.keep_alive = false;
        self.sink = resp.encode();
        core::mem::take(&mut self.sink)
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if !self.consumed {
            if let Some(v) = &self.violations {
                v.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// Bounded keep-alive connection pool with backpressure tracking.
#[derive(Clone, Debug)]
pub struct Http1ConnPool<T> {
    idle: VecDeque<T>,
    max_idle: usize,
}

impl<T> Http1ConnPool<T> {
    /// Create a pool retaining at most `max_idle` idle connections.
    pub fn new(max_idle: usize) -> Self {
        Self {
            idle: VecDeque::new(),
            max_idle,
        }
    }

    /// Acquire a pooled idle connection, if one is available.
    pub fn acquire(&mut self) -> Option<T> {
        self.idle.pop_front()
    }

    /// Return a healthy keep-alive connection; returns `false` if dropped due to backpressure cap.
    pub fn release(&mut self, conn: T) -> bool {
        if self.idle.len() >= self.max_idle {
            return false;
        }
        self.idle.push_back(conn);
        true
    }

    /// Current idle connection count.
    pub fn len(&self) -> usize {
        self.idle.len()
    }

    /// True if no idle connections are stored.
    pub fn is_empty(&self) -> bool {
        self.idle.is_empty()
    }
}

/// Incremental bounded HTTP/1.1 request reader supporting arbitrary fragmentation,
/// HTTP pipelining, slowloris deadline checks (via caller-supplied monotonic `now_ns`),
/// and explicit reset on framing errors or peer disconnect.
#[derive(Clone, Debug)]
pub struct Http1ConnReader {
    cfg: Http1Config,
    buf: Vec<u8>,
    req_start_ns: Option<u64>,
    max_buf_bytes: usize,
}

impl Http1ConnReader {
    /// Creates a bounded reader enforcing `cfg`.
    pub fn new(cfg: Http1Config) -> Self {
        let max_buf_bytes = cfg
            .max_header_bytes
            .saturating_add(cfg.max_body_bytes)
            .saturating_add(4096);
        Self {
            cfg,
            buf: Vec::new(),
            req_start_ns: None,
            max_buf_bytes,
        }
    }

    /// Clears buffered bytes and active request timer (on RST or keep-alive reset).
    pub fn reset(&mut self) {
        self.buf.clear();
        self.req_start_ns = None;
    }

    /// Current unread buffered bytes.
    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    /// Appends a network chunk (even 1 byte at a time) while enforcing header/body caps
    /// and starting the slowloris deadline timer on the first byte of each request.
    pub fn feed(&mut self, chunk: &[u8], now_ns: u64) -> Result<(), Http1Error> {
        if let Some(t0) = self.req_start_ns {
            if u128::from(now_ns.saturating_sub(t0)) > self.cfg.deadline.as_nanos() {
                return Err(Http1Error::DeadlineExceeded);
            }
        }
        if chunk.is_empty() {
            return Ok(());
        }
        if self.req_start_ns.is_none() {
            self.req_start_ns = Some(now_ns);
        }
        if self.buf.len().checked_add(chunk.len()).map_or(true, |n| n > self.max_buf_bytes) {
            return Err(Http1Error::BodyLimit);
        }
        self.buf.extend_from_slice(chunk);
        Ok(())
    }

    /// Attempts to parse the next complete (possibly pipelined) request from the buffer.
    /// Returns `Ok(None)` when more bytes are needed. Preserves trailing pipelined bytes.
    pub fn next_request(&mut self, now_ns: u64) -> Result<Option<OwnedHttp1Request>, Http1Error> {
        if self.buf.is_empty() {
            return Ok(None);
        }
        let started = *self.req_start_ns.get_or_insert(now_ns);
        let elapsed = now_ns.saturating_sub(started);
        match Http1Request::parse_with_elapsed_ns(&self.buf, &self.cfg, elapsed) {
            Ok(req) => {
                let consumed = req.consumed;
                let expects_continue = req.expects_continue();
                let owned = OwnedHttp1Request {
                    method: req.method.to_owned(),
                    target: req.target.to_owned(),
                    version: req.version.to_owned(),
                    headers: req
                        .headers
                        .iter()
                        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                        .collect(),
                    body: req.body,
                    keep_alive: req.keep_alive,
                    expects_continue,
                };
                self.buf.drain(..consumed);
                self.req_start_ns = if self.buf.is_empty() { None } else { Some(now_ns) };
                Ok(Some(owned))
            }
            Err(Http1Error::Incomplete) => Ok(None),
            Err(e) => {
                self.reset();
                Err(e)
            }
        }
    }
}

/// Owned HTTP/1.1 request extracted by [`Http1ConnReader`] across pipelined reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedHttp1Request {
    /// HTTP method.
    pub method: String,
    /// Request target.
    pub target: String,
    /// HTTP version string.
    pub version: String,
    /// Header pairs.
    pub headers: Vec<(String, String)>,
    /// Decoded request body bytes.
    pub body: Vec<u8>,
    /// Whether keep-alive remains enabled.
    pub keep_alive: bool,
    /// Whether `Expect: 100-continue` was requested.
    pub expects_continue: bool,
}

#[cfg(feature = "std")]
fn check_deadline(started_at: Option<Instant>, deadline: Duration) -> Result<(), Http1Error> {
    if let Some(t0) = started_at {
        if t0.elapsed() > deadline {
            return Err(Http1Error::DeadlineExceeded);
        }
    }
    Ok(())
}

pub(crate) fn trim_ows(s: &str) -> &str {
    let bytes = s.as_bytes();
    let start = bytes
        .iter()
        .position(|&b| b != b' ' && b != b'\t')
        .unwrap_or(bytes.len());
    let end = bytes[start..]
        .iter()
        .rposition(|&b| b != b' ' && b != b'\t')
        .map_or(start, |rel| start + rel + 1);
    s.get(start..end).unwrap_or("")
}

fn trim_end_ows(s: &str) -> &str {
    let bytes = s.as_bytes();
    let end = bytes
        .iter()
        .rposition(|&b| b != b' ' && b != b'\t')
        .map_or(0, |i| i + 1);
    s.get(..end).unwrap_or("")
}

fn parse_transfer_encoding(val: &str, chunked: &mut bool) -> Result<(), Http1Error> {
    let mut saw_coding = false;
    let mut chunked_before_last = false;
    for tok in val.split(',').map(trim_ows) {
        if tok.is_empty() {
            return Err(Http1Error::Malformed("empty Transfer-Encoding token"));
        }
        saw_coding = true;
        if *chunked {
            chunked_before_last = true;
        }
        if tok.eq_ignore_ascii_case("identity") {
            continue;
        } else if tok.eq_ignore_ascii_case("chunked") {
            *chunked = true;
        } else {
            return Err(Http1Error::Malformed("unsupported Transfer-Encoding"));
        }
    }
    if !saw_coding || chunked_before_last {
        return Err(Http1Error::Malformed("invalid Transfer-Encoding"));
    }
    Ok(())
}

const TCHAR_TABLE: [bool; 256] = {
    let mut t = [false; 256];
    let mut i = b'0' as usize;
    while i <= b'9' as usize {
        t[i] = true;
        i += 1;
    }
    i = b'A' as usize;
    while i <= b'Z' as usize {
        t[i] = true;
        i += 1;
    }
    i = b'a' as usize;
    while i <= b'z' as usize {
        t[i] = true;
        i += 1;
    }
    const EXTRA: &[u8] = b"!#$%&'*+-.^_`|~";
    let mut j = 0;
    while j < EXTRA.len() {
        t[EXTRA[j] as usize] = true;
        j += 1;
    }
    t
};

pub(crate) fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| TCHAR_TABLE[b as usize])
}

pub(crate) fn has_ctl_or_nul(s: &str) -> bool {
    s.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f)
}

fn parse_strict_decimal(val: &str) -> Option<usize> {
    if val.is_empty() || !val.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    val.parse::<usize>().ok()
}

fn parse_strict_hex(val: &str) -> Option<usize> {
    if val.is_empty() || !val.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    usize::from_str_radix(val, 16).ok()
}

fn find_crlf(haystack: &[u8]) -> Option<usize> {
    let len = haystack.len();
    if len < 2 {
        return None;
    }
    let mut i = 0;
    while i + 1 < len {
        let b1 = haystack[i + 1];
        if b1 == b'\n' && haystack[i] == b'\r' {
            return Some(i);
        }
        i += if b1 == b'\r' { 1 } else { 2 };
    }
    None
}

fn find_crlf_crlf(haystack: &[u8]) -> Option<usize> {
    let len = haystack.len();
    if len < 4 {
        return None;
    }
    let mut i = 0;
    while i + 3 < len {
        let b3 = haystack[i + 3];
        if b3 == b'\n' {
            if haystack[i] == b'\r' && haystack[i + 1] == b'\n' && haystack[i + 2] == b'\r' {
                return Some(i);
            }
            i += 2;
        } else if b3 == b'\r' {
            i += 1;
        } else {
            i += 4;
        }
    }
    None
}

fn try_clone_slice(src: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    out.try_reserve_exact(src.len()).ok()?;
    out.extend_from_slice(src);
    Some(out)
}

fn try_string_from_str(src: &str) -> Option<String> {
    let mut out = String::new();
    out.try_reserve_exact(src.len()).ok()?;
    out.push_str(src);
    Some(out)
}

fn format_radix(buf: &mut [u8; 64], mut n: usize, radix: usize) -> &[u8] {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut i = buf.len();
    loop {
        if i == 0 {
            break;
        }
        i -= 1;
        buf[i] = DIGITS.get(n % radix).copied().unwrap_or(b'0');
        n /= radix;
        if n == 0 {
            break;
        }
    }
    buf.get(i..).unwrap_or(&[])
}

fn push_radix(out: &mut Vec<u8>, n: usize, radix: usize) {
    let mut buf = [0u8; 64];
    out.extend_from_slice(format_radix(&mut buf, n, radix));
}
