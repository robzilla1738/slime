//! Unified protocol codec facade across HTTP/1.1, HTTP/2, HTTP/3 (QPACK + QUIC varints),
//! and RFC 6455 WebSocket frames.

use crate::http1::{Http1Config, Http1Error, Http1Request, Http1Response};
use crate::http2::{H2Connection, H2Error, H2Event, H2Frame};
use crate::http3::{H3Connection, H3Error, H3ErrorCode, H3Event, H3Frame, H3Settings};
use crate::qpack::{QpackDecoder, QpackEncoder, QpackError};
use crate::quic::{decode_varint, encode_varint, QuicError};
use crate::ws::{WsConfig, WsError, WsFrame, WsOpcode};

/// Negotiated HTTP protocol family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolVersion {
    /// HTTP/1.1 (`http/1.1`).
    Http1,
    /// HTTP/2 (`h2`).
    Http2,
    /// HTTP/3 over QUIC (`h3`).
    Http3,
}

impl ProtocolVersion {
    /// Returns the canonical ALPN protocol token (`http/1.1`, `h2`, `h3`).
    pub const fn alpn_token(self) -> &'static str {
        match self {
            Self::Http1 => "http/1.1",
            Self::Http2 => "h2",
            Self::Http3 => "h3",
        }
    }

    /// Parses an ALPN protocol token into a [`ProtocolVersion`], failing closed on unknown tokens.
    pub fn from_alpn(token: &str) -> Option<Self> {
        match token {
            "http/1.1" => Some(Self::Http1),
            "h2" => Some(Self::Http2),
            "h3" => Some(Self::Http3),
            _ => None,
        }
    }
}

/// Errors produced by the unified protocol facade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnifiedError {
    /// HTTP/1.1 parsing or validation error.
    Http1(Http1Error),
    /// HTTP/2 framing or state-machine error.
    Http2(H2Error),
    /// HTTP/3 framing or stream error.
    Http3(H3Error),
    /// QPACK header compression error.
    Qpack(QpackError),
    /// QUIC varint or packet codec error.
    Quic(QuicError),
    /// WebSocket RFC 6455 frame error.
    Ws(WsError),
    /// No mutually supported ALPN token was offered.
    UnsupportedAlpn(String),
}

impl From<Http1Error> for UnifiedError {
    fn from(e: Http1Error) -> Self { Self::Http1(e) }
}
impl From<H2Error> for UnifiedError {
    fn from(e: H2Error) -> Self { Self::Http2(e) }
}
impl From<H3Error> for UnifiedError {
    fn from(e: H3Error) -> Self { Self::Http3(e) }
}
impl From<QpackError> for UnifiedError {
    fn from(e: QpackError) -> Self { Self::Qpack(e) }
}
impl From<QuicError> for UnifiedError {
    fn from(e: QuicError) -> Self { Self::Quic(e) }
}
impl From<WsError> for UnifiedError {
    fn from(e: WsError) -> Self { Self::Ws(e) }
}

/// Negotiates the highest mutually supported protocol from ALPN offers.
pub fn negotiate_protocol(alpn_offer: &[&str]) -> Result<ProtocolVersion, UnifiedError> {
    for &want in &["h3", "h2", "http/1.1"] {
        if alpn_offer.contains(&want) {
            return ProtocolVersion::from_alpn(want)
                .ok_or_else(|| UnifiedError::UnsupportedAlpn(want.to_owned()));
        }
    }
    Err(UnifiedError::UnsupportedAlpn(alpn_offer.join(",")))
}

/// Encodes an HTTP/1.1 request wire frame using the shared request model,
/// rejecting empty values, whitespace, NUL, or control bytes to prevent CRLF injection.
pub fn encode_http1_request(
    method: &str,
    target: &str,
    host: &str,
    body: &[u8],
) -> Result<Vec<u8>, UnifiedError> {
    let bad_hdr_val = |s: &str| s.is_empty() || s.bytes().any(|b| b <= 0x20 || b == 0x7f);
    if bad_hdr_val(method) {
        return Err(UnifiedError::Http1(Http1Error::Malformed("invalid HTTP/1.1 method")));
    }
    if bad_hdr_val(target) {
        return Err(UnifiedError::Http1(Http1Error::Malformed("invalid HTTP/1.1 target")));
    }
    if bad_hdr_val(host) {
        return Err(UnifiedError::Http1(Http1Error::Malformed("invalid HTTP/1.1 host")));
    }
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    head.extend_from_slice(body);
    Ok(head)
}

/// Decodes a complete HTTP/1.1 request or returns a structured error without panicking.
pub fn decode_http1_request(bytes: &[u8]) -> Result<Http1Request<'_>, UnifiedError> {
    Ok(Http1Request::parse(bytes, &Http1Config::default(), None)?)
}

/// Decodes an HTTP/1.1 response or returns a structured error without panicking.
pub fn decode_http1_response(bytes: &[u8]) -> Result<(Http1Response, usize), UnifiedError> {
    Ok(Http1Response::parse(bytes, &Http1Config::default())?)
}

/// Decodes sequential HTTP/2 frames from `bytes` and drives `conn.receive_frame`.
pub fn h2_feed_bytes(conn: &mut H2Connection, bytes: &[u8]) -> Result<Vec<H2Event>, UnifiedError> {
    let mut pos = 0usize;
    let mut events = Vec::new();
    while pos < bytes.len() {
        let (frame, consumed) = H2Frame::decode(&bytes[pos..], 16_384)?;
        if consumed == 0 {
            break;
        }
        pos += consumed;
        if let Some(ev) = conn.receive_frame(frame)? {
            events.push(ev);
        }
    }
    Ok(events)
}

/// Encodes an HTTP/2 frame header + payload without panicking.
pub fn h2_encode_frame(frame: &H2Frame) -> Vec<u8> {
    frame.encode()
}

/// Encodes an HTTP/3 unidirectional control stream (`0x00` + `SETTINGS`) and a
/// request stream (`HEADERS` + optional `DATA`) using QPACK + QUIC varints.
pub fn h3_encode_request(
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), UnifiedError> {
    let mut enc = QpackEncoder::new(0);
    let owned_hdrs: Vec<(String, String)> = headers
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let field_sec = enc.encode_field_section(&owned_hdrs);
    let mut ctrl = Vec::new();
    encode_varint(&mut ctrl, 0x00)?;
    H3Frame::Settings(H3Settings::default()).encode(&mut ctrl)?;
    let mut stream = Vec::new();
    H3Frame::Headers(field_sec.header_block).encode(&mut stream)?;
    if !body.is_empty() {
        H3Frame::Data(body.to_vec()).encode(&mut stream)?;
    }
    Ok((ctrl, stream))
}

/// Decodes an HTTP/3 control stream (via `conn.on_stream_data`) and request stream
/// frames + QPACK headers without panicking.
pub fn h3_decode_request(
    conn: &mut H3Connection,
    stream_id: u64,
    ctrl_bytes: &[u8],
    stream_bytes: &[u8],
) -> Result<Vec<H3Event>, UnifiedError> {
    let mut out = Vec::new();
    if !ctrl_bytes.is_empty() {
        out.extend(conn.on_stream_data(2, ctrl_bytes, false)?);
    }
    let dec = QpackDecoder::new(0, 0);
    let mut pos = 0usize;
    while pos < stream_bytes.len() {
        let Some((frame, consumed)) = H3Frame::decode_one(&stream_bytes[pos..])? else {
            return Err(UnifiedError::Http3(H3Error::new(
                H3ErrorCode::FrameError,
                "truncated HTTP/3 frame",
            )));
        };
        if consumed == 0 {
            break;
        }
        pos += consumed;
        let end_stream = pos == stream_bytes.len();
        match frame {
            H3Frame::Headers(block) => {
                let (hdrs, _ric) = dec.decode_field_section(&block)?;
                out.push(H3Event::Headers {
                    stream_id,
                    headers: hdrs,
                    end_stream,
                    is_trailer: false,
                });
            }
            H3Frame::Data(data) => {
                out.push(H3Event::Data {
                    stream_id,
                    data,
                    end_stream,
                });
            }
            H3Frame::Settings(s) => {
                out.push(H3Event::Settings(s));
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Round-trips a QUIC RFC 9000 variable-length integer via the unified error type.
pub fn quic_encode_varint(val: u64) -> Result<Vec<u8>, UnifiedError> {
    let mut out = Vec::new();
    encode_varint(&mut out, val)?;
    Ok(out)
}

/// Decodes a QUIC RFC 9000 variable-length integer via the unified error type.
pub fn quic_decode_varint(buf: &[u8]) -> Result<(u64, usize), UnifiedError> {
    let mut pos = 0usize;
    let val = decode_varint(buf, &mut pos)?;
    Ok((val, pos))
}

/// Encodes a single RFC 6455 WebSocket frame.
pub fn ws_encode_frame(opcode: WsOpcode, payload: &[u8], fin: bool, mask: Option<[u8; 4]>) -> Vec<u8> {
    WsFrame {
        fin,
        opcode,
        payload: payload.to_vec(),
    }
    .encode(mask)
}

/// Decodes a single RFC 6455 WebSocket frame under `cfg` bounds.
pub fn ws_decode_frame(bytes: &[u8], cfg: &WsConfig) -> Result<(WsFrame, usize), UnifiedError> {
    Ok(WsFrame::decode(bytes, cfg)?)
}
