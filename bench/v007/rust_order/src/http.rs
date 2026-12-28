//! Bounded HTTP/1.0+1.1 framing matching bench/v007/w5/contract.json.

pub const MAX_HEADER_BYTES: usize = 4096;
pub const MAX_BODY_BYTES: usize = 16384;

pub enum HttpTarget<'a> {
    Health,
    Import,
    Order(&'a str),
    Request(&'a str),
}

pub struct ParsedHead<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub content_length: usize,
    pub keep_alive: bool,
}

pub enum HeadError {
    Status(u16, &'static str),
}

pub fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|pos| pos + 4)
}

pub fn parse_head(header: &[u8]) -> Result<ParsedHead<'_>, HeadError> {
    let text = std::str::from_utf8(header).map_err(|_| HeadError::Status(400, "invalid_request"))?;
    let trimmed = text.strip_suffix("\r\n\r\n").unwrap_or(text);
    let mut lines = trimmed.split("\r\n");
    let req_line = lines.next().ok_or(HeadError::Status(400, "invalid_request"))?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next().ok_or(HeadError::Status(400, "invalid_request"))?;
    let path = parts.next().ok_or(HeadError::Status(400, "invalid_request"))?;
    let version = parts.next().ok_or(HeadError::Status(400, "invalid_request"))?;
    if parts.next().is_some() || (version != "HTTP/1.1" && version != "HTTP/1.0") {
        return Err(HeadError::Status(400, "invalid_request"));
    }

    let mut keep_alive = version == "HTTP/1.1";
    let mut content_length: Option<usize> = None;
    let mut content_type_json = false;

    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((raw_name, raw_val)) = line.split_once(':') else {
            return Err(HeadError::Status(400, "invalid_request"));
        };
        let name = raw_name.trim();
        let val = raw_val.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(HeadError::Status(400, "invalid_request"));
        }
        if name.eq_ignore_ascii_case("content-length") {
            if content_length.is_some() || val.is_empty() || !val.bytes().all(|b| b.is_ascii_digit()) {
                return Err(HeadError::Status(400, "invalid_content_length"));
            }
            let parsed = val
                .parse::<usize>()
                .map_err(|_| HeadError::Status(400, "invalid_content_length"))?;
            if parsed > MAX_BODY_BYTES {
                return Err(HeadError::Status(413, "body_too_large"));
            }
            content_length = Some(parsed);
        } else if name.eq_ignore_ascii_case("content-type") {
            let media = val.split(';').next().unwrap_or("").trim();
            content_type_json = media.eq_ignore_ascii_case("application/json");
        } else if name.eq_ignore_ascii_case("connection") {
            if val.eq_ignore_ascii_case("close") {
                keep_alive = false;
            } else if val.eq_ignore_ascii_case("keep-alive") {
                keep_alive = true;
            }
        }
    }

    if method == "POST" && path == "/import" && !content_type_json {
        return Err(HeadError::Status(415, "expected_json"));
    }

    Ok(ParsedHead {
        method,
        path,
        content_length: content_length.unwrap_or(0),
        keep_alive,
    })
}

pub fn route<'a>(method: &str, path: &'a str) -> Option<HttpTarget<'a>> {
    if method == "GET" && path == "/health" {
        return Some(HttpTarget::Health);
    }
    if method == "POST" && path == "/import" {
        return Some(HttpTarget::Import);
    }
    if method == "GET" {
        let mut parts = path.split('/');
        if parts.next() != Some("") {
            return None;
        }
        let resource = parts.next()?;
        let id = parts.next()?;
        if id.is_empty() || parts.next().is_some() {
            return None;
        }
        if resource == "requests" && is_valid_req_id(id) {
            return Some(HttpTarget::Request(id));
        }
        if resource == "orders" && !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()) {
            if id.parse::<u64>().is_ok() {
                return Some(HttpTarget::Order(id));
            }
        }
    }
    None
}

pub fn is_valid_req_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn encode_error(code: &str) -> String {
    format!("{{\"error\":\"{}\"}}", code)
}

pub fn encode_response(status: u16, body: &str, keep_alive: bool) -> (Vec<u8>, bool) {
    let eff_keep = keep_alive && status < 400;
    let conn = if eff_keep { "keep-alive" } else { "close" };
    let mut buf = Vec::with_capacity(128 + body.len());
    use std::io::Write;
    let _ = write!(
        buf,
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: {}\r\n\r\n{}",
        status,
        reason(status),
        body.len(),
        conn,
        body
    );
    (buf, !eff_keep)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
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
        _ => "Internal Server Error",
    }
}
