//! Read one completed text response on the private, connection-close replay
//! transport. Incomplete framing is missing evidence, never an empty receipt.

fn split<'a>(raw: &'a [u8], delimiter: &[u8]) -> Result<(&'a [u8], &'a [u8]), &'static str> {
    let end = raw
        .windows(delimiter.len())
        .position(|w| w == delimiter)
        .ok_or("incomplete HTTP framing")?;
    Ok((&raw[..end], &raw[end + delimiter.len()..]))
}

fn chunks(mut input: &[u8]) -> Result<Vec<u8>, &'static str> {
    let mut output = Vec::new();
    loop {
        let (line, rest) = split(input, b"\r\n")?;
        let digits = line.split(|&b| b == b';').next().unwrap_or_default();
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err("invalid HTTP chunk size");
        }
        let length = usize::from_str_radix(std::str::from_utf8(digits).expect("ASCII hex"), 16)
            .map_err(|_| "HTTP chunk too large")?;
        if length == 0 {
            input = rest;
            loop {
                let (trailer, next) = split(input, b"\r\n")?;
                if trailer.is_empty() {
                    return if next.is_empty() {
                        Ok(output)
                    } else {
                        Err("trailing HTTP data")
                    };
                }
                if !trailer.contains(&b':') {
                    return Err("invalid HTTP trailer");
                }
                input = next;
            }
        }
        let (data, next) = rest.split_at_checked(length).ok_or("short HTTP chunk")?;
        input = next
            .strip_prefix(b"\r\n")
            .ok_or("missing HTTP chunk delimiter")?;
        output.extend_from_slice(data);
    }
}

pub(super) fn decode(raw: &[u8], method: &str) -> Result<(i64, String), &'static str> {
    let (head, body) = split(raw, b"\r\n\r\n")?;
    let mut lines = std::str::from_utf8(head)
        .map_err(|_| "non-text HTTP headers")?
        .split("\r\n");
    let mut status = lines.next().unwrap_or_default().split_whitespace();
    if !matches!(status.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
        return Err("unsupported HTTP version");
    }
    let code = status
        .next()
        .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
        .filter(|s| (200..600).contains(s))
        .ok_or("expected a final HTTP status")?;
    let mut length = None;
    let mut chunked = false;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or("incomplete HTTP header")?;
        if name.is_empty() || name.bytes().any(|c| c <= 32 || c == 127) {
            return Err("invalid HTTP header name");
        }
        let value = value.trim();
        if name.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err("ambiguous HTTP length");
            }
            length = Some(value.parse::<usize>().map_err(|_| "invalid HTTP length")?);
        } else if name.eq_ignore_ascii_case("Transfer-Encoding") {
            if chunked || !value.eq_ignore_ascii_case("chunked") {
                return Err("unsupported HTTP transfer encoding");
            }
            chunked = true;
        }
    }
    if chunked && length.is_some() {
        return Err("conflicting HTTP framing");
    }
    let bytes = if method == "HEAD" || matches!(code, 204 | 304) {
        if !body.is_empty() {
            return Err("unexpected HTTP body");
        }
        Vec::new()
    } else if chunked {
        chunks(body)?
    } else {
        if length.is_some_and(|n| n != body.len()) {
            return Err("HTTP body length mismatch");
        }
        body.to_vec()
    };
    Ok((
        code,
        String::from_utf8(bytes).map_err(|_| "non-UTF-8 HTTP receipt")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn measures_octets_before_decoding_receipts() {
        for message in [
            "HTTP/1.1 201 Created\r\ncontent-length: 2\r\n\r\né".as_bytes(),
            b"HTTP/1.0 201 Created\r\n\r\n\xc3\xa9",
            b"HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n\xc3\r\n1\r\n\xa9\r\n0\r\n\r\n",
        ] {
            assert_eq!(decode(message, "POST"), Ok((201, "é".into())));
        }
        assert_eq!(
            decode(b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n", "HEAD"),
            Ok((200, String::new()))
        );
    }

    #[test]
    fn cannot_prove_a_partial_or_ambiguous_receipt() {
        for raw in [
            b"HTTP/1.1 200 OK".as_slice(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\n{}",
            b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n{}",
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n",
            b"HTTP/1.1 200 OK\r\n\r\n\xff",
        ] {
            assert!(decode(raw, "POST").is_err());
        }
    }
}
