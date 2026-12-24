//! Bounded LSP 3.17 `Content-Length` stdio message framing.

use std::fmt;
use std::io::{self, BufRead, Write};

/// Hard cap on a single LSP message payload (16 MiB) preventing OOM on malformed headers.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Framing or I/O errors returned by [`read_message`] and [`write_message`].
#[derive(Debug)]
pub enum TransportError {
    /// Underlying I/O error.
    Io(io::Error),
    /// Missing `Content-Length` header.
    MissingContentLength,
    /// Invalid or overflowing `Content-Length` value.
    InvalidContentLength,
    /// Payload exceeds [`MAX_MESSAGE_BYTES`].
    MessageTooLarge(usize),
    /// Non-UTF-8 message body.
    InvalidUtf8,
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::Io(e) => write!(f, "transport I/O error: {e}"),
            TransportError::MissingContentLength => write!(f, "missing Content-Length header"),
            TransportError::InvalidContentLength => write!(f, "invalid Content-Length header"),
            TransportError::MessageTooLarge(n) => {
                write!(f, "LSP message size {n} exceeds limit {MAX_MESSAGE_BYTES}")
            }
            TransportError::InvalidUtf8 => write!(f, "LSP message body is not valid UTF-8"),
        }
    }
}

impl std::error::Error for TransportError {}

impl From<io::Error> for TransportError {
    fn from(e: io::Error) -> Self {
        TransportError::Io(e)
    }
}

/// Reads one `Content-Length` framed JSON-RPC message. Returns `Ok(None)` on clean EOF.
pub fn read_message<R: BufRead>(reader: &mut R) -> Result<Option<String>, TransportError> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    let mut saw_header = false;

    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            if !saw_header {
                return Ok(None);
            }
            return Err(TransportError::MissingContentLength);
        }
        saw_header = true;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((key, val)) = trimmed.split_once(':') {
            if key.trim().eq_ignore_ascii_case("content-length") {
                let parsed = val
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| TransportError::InvalidContentLength)?;
                if parsed > MAX_MESSAGE_BYTES {
                    return Err(TransportError::MessageTooLarge(parsed));
                }
                content_length = Some(parsed);
            }
        }
    }

    let len = content_length.ok_or(TransportError::MissingContentLength)?;
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    String::from_utf8(body)
        .map(Some)
        .map_err(|_| TransportError::InvalidUtf8)
}

/// Writes one JSON-RPC payload with an LSP `Content-Length` header and flushes.
pub fn write_message<W: Write>(writer: &mut W, payload: &str) -> Result<(), TransportError> {
    write!(
        writer,
        "Content-Length: {}\r\n\r\n{}",
        payload.len(),
        payload
    )?;
    writer.flush()?;
    Ok(())
}
