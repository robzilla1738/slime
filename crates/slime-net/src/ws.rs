//! RFC 6455 WebSocket handshake (`Sec-WebSocket-Accept`), frame codec with masking,
//! fragmentation reassembly, strict UTF-8 validation, control-frame invariants,
//! and Autobahn-style conformance checks.

use alloc::borrow::ToOwned;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use crate::crypto::{base64_encode_20, sha1_pair};
use crate::http1::{has_ctl_or_nul, is_valid_header_name, trim_ows};

/// RFC 6455 WebSocket handshake GUID.
pub const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Compute the 28-byte RFC 6455 `Sec-WebSocket-Accept` value without heap allocation.
pub fn ws_accept_key_bytes(client_key: &str) -> [u8; 28] {
    base64_encode_20(&sha1_pair(trim_ows(client_key).as_bytes(), WS_GUID.as_bytes()))
}

/// Compute the RFC 6455 `Sec-WebSocket-Accept` header value from `Sec-WebSocket-Key`.
pub fn ws_accept_key(client_key: &str) -> String {
    let bytes = ws_accept_key_bytes(client_key);
    core::str::from_utf8(&bytes).unwrap_or("").to_owned()
}

/// Configuration limits for WebSocket decoding.
#[derive(Clone, Copy, Debug)]
pub struct WsConfig {
    /// Maximum reassembled message payload bytes.
    pub max_message_bytes: usize,
    /// True when decoding frames received from a client (RFC 6455 requires masking).
    pub require_masked: bool,
    /// True when decoding frames received from a server (RFC 6455 forbids masking).
    pub forbid_masked: bool,
}

impl WsConfig {
    /// Server-side defaults (client->server frames MUST be masked).
    pub const fn server(max_message_bytes: usize) -> Self {
        Self {
            max_message_bytes,
            require_masked: true,
            forbid_masked: false,
        }
    }

    /// Client-side defaults (server->client frames MUST be unmasked).
    pub const fn client(max_message_bytes: usize) -> Self {
        Self {
            max_message_bytes,
            require_masked: false,
            forbid_masked: true,
        }
    }
}

/// WebSocket opcode (RFC 6455 §5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsOpcode {
    /// `0x0` continuation frame.
    Continuation,
    /// `0x1` UTF-8 text frame.
    Text,
    /// `0x2` binary frame.
    Binary,
    /// `0x8` connection close control frame.
    Close,
    /// `0x9` ping control frame.
    Ping,
    /// `0xA` pong control frame.
    Pong,
}

impl WsOpcode {
    /// Parse a 4-bit wire opcode, rejecting reserved opcodes.
    pub fn from_wire(v: u8) -> Result<Self, WsError> {
        match v {
            0x0 => Ok(Self::Continuation),
            0x1 => Ok(Self::Text),
            0x2 => Ok(Self::Binary),
            0x8 => Ok(Self::Close),
            0x9 => Ok(Self::Ping),
            0xA => Ok(Self::Pong),
            _ => Err(WsError::Protocol("reserved opcode")),
        }
    }

    /// Wire byte representation.
    pub const fn to_wire(self) -> u8 {
        match self {
            Self::Continuation => 0x0,
            Self::Text => 0x1,
            Self::Binary => 0x2,
            Self::Close => 0x8,
            Self::Ping => 0x9,
            Self::Pong => 0xA,
        }
    }

    /// True for control opcodes (`Close`, `Ping`, `Pong`).
    pub const fn is_control(self) -> bool {
        matches!(self, Self::Close | Self::Ping | Self::Pong)
    }
}

/// Validated RFC 6455 close status code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WsCloseCode(pub u16);

impl WsCloseCode {
    /// Normal closure (`1000`).
    pub const NORMAL: Self = Self(1000);
    /// Protocol error (`1002`).
    pub const PROTOCOL_ERROR: Self = Self(1002);
    /// Invalid frame payload data (`1007`).
    pub const INVALID_DATA: Self = Self(1007);
    /// Message too big (`1009`).
    pub const TOO_BIG: Self = Self(1009);

    /// Return `true` if `code` is legal on the wire per RFC 6455 §7.4.1.
    pub const fn is_valid_wire(code: u16) -> bool {
        matches!(code, 1000..=1003 | 1007..=1011 | 3000..=4999)
    }
}

/// WebSocket protocol and framing errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsError {
    /// Input buffer does not yet hold a complete frame.
    Incomplete,
    /// Protocol violation (`1002`).
    Protocol(&'static str),
    /// Invalid UTF-8 in text or close reason payload (`1007`).
    InvalidUtf8,
    /// Payload exceeded configured maximum message size (`1009`).
    MessageTooBig,
    /// Invalid close status code (`1002`).
    InvalidCloseCode(u16),
}

impl fmt::Display for WsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Incomplete => write!(f, "incomplete WebSocket frame"),
            Self::Protocol(msg) => write!(f, "WebSocket protocol error: {msg}"),
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in WebSocket text payload"),
            Self::MessageTooBig => write!(f, "WebSocket message exceeds max size"),
            Self::InvalidCloseCode(c) => write!(f, "invalid WebSocket close code {c}"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for WsError {}

/// One decoded RFC 6455 frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsFrame {
    /// FIN bit.
    pub fin: bool,
    /// Frame opcode.
    pub opcode: WsOpcode,
    /// Unmasked payload bytes.
    pub payload: Vec<u8>,
}

impl WsFrame {
    /// Encode a WebSocket frame; when `mask_key` is `Some`, XOR-masks the payload.
    pub fn encode(&self, mask_key: Option<[u8; 4]>) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.payload.len().saturating_add(14));
        self.write_encoded(mask_key, &mut out);
        out
    }

    /// Encode a WebSocket frame with fallible allocation for FFI boundaries.
    pub fn try_encode(&self, mask_key: Option<[u8; 4]>) -> Result<Vec<u8>, WsError> {
        let header_len = if self.payload.len() <= 125 {
            2usize
        } else if self.payload.len() <= 65_535 {
            4
        } else {
            10
        } + if mask_key.is_some() { 4 } else { 0 };
        let total = self
            .payload
            .len()
            .checked_add(header_len)
            .ok_or(WsError::MessageTooBig)?;
        let mut out = Vec::new();
        out.try_reserve_exact(total).map_err(|_| WsError::MessageTooBig)?;
        self.write_encoded(mask_key, &mut out);
        Ok(out)
    }

    fn write_encoded(&self, mask_key: Option<[u8; 4]>, out: &mut Vec<u8>) {
        let b0 = (if self.fin { 0x80 } else { 0 }) | self.opcode.to_wire();
        out.push(b0);
        let mask_bit = if mask_key.is_some() { 0x80 } else { 0 };
        let len = self.payload.len();
        if len <= 125 {
            out.push(mask_bit | (len as u8));
        } else if len <= 65_535 {
            out.push(mask_bit | 126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            out.push(mask_bit | 127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
        if let Some(key) = mask_key {
            out.extend_from_slice(&key);
            for (i, &b) in self.payload.iter().enumerate() {
                out.push(b ^ key[i % 4]);
            }
        } else {
            out.extend_from_slice(&self.payload);
        }
    }

    /// Decode one RFC 6455 frame from `buf`, enforcing RSV, masking, control-frame,
    /// length, and close-code invariants. Returns `(frame, bytes_consumed)`.
    pub fn decode(buf: &[u8], cfg: &WsConfig) -> Result<(Self, usize), WsError> {
        if buf.len() < 2 {
            return Err(WsError::Incomplete);
        }
        let b0 = buf[0];
        let b1 = buf[1];
        if (b0 & 0x70) != 0 {
            return Err(WsError::Protocol("non-zero RSV bits without extension"));
        }
        let fin = (b0 & 0x80) != 0;
        let opcode = WsOpcode::from_wire(b0 & 0x0f)?;
        let masked = (b1 & 0x80) != 0;
        if cfg.require_masked && !masked {
            return Err(WsError::Protocol("client frame must be masked"));
        }
        if cfg.forbid_masked && masked {
            return Err(WsError::Protocol("server frame must not be masked"));
        }

        let mut pos = 2usize;
        let payload_len: usize = match b1 & 0x7f {
            n @ 0..=125 => n as usize,
            126 => {
                if buf.len() < pos + 2 {
                    return Err(WsError::Incomplete);
                }
                let n = u16::from_be_bytes([buf[pos], buf[pos + 1]]) as usize;
                pos += 2;
                if n < 126 {
                    return Err(WsError::Protocol("non-minimal 16-bit payload length"));
                }
                n
            }
            _ => {
                if buf.len() < pos + 8 {
                    return Err(WsError::Incomplete);
                }
                let n64 = u64::from_be_bytes([
                    buf[pos],
                    buf[pos + 1],
                    buf[pos + 2],
                    buf[pos + 3],
                    buf[pos + 4],
                    buf[pos + 5],
                    buf[pos + 6],
                    buf[pos + 7],
                ]);
                pos += 8;
                if (n64 >> 63) != 0 {
                    return Err(WsError::Protocol("64-bit length MSB must be zero"));
                }
                if n64 <= 65_535 {
                    return Err(WsError::Protocol("non-minimal 64-bit payload length"));
                }
                usize::try_from(n64).map_err(|_| WsError::MessageTooBig)?
            }
        };

        if opcode.is_control() {
            if !fin {
                return Err(WsError::Protocol("fragmented control frame"));
            }
            if payload_len > 125 {
                return Err(WsError::Protocol("control frame payload exceeds 125 bytes"));
            }
        }
        if payload_len > cfg.max_message_bytes {
            return Err(WsError::MessageTooBig);
        }

        let mask_key = if masked {
            if buf.len() < pos + 4 {
                return Err(WsError::Incomplete);
            }
            let k = [buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]];
            pos += 4;
            Some(k)
        } else {
            None
        };

        let end = pos.checked_add(payload_len).ok_or(WsError::MessageTooBig)?;
        if buf.len() < end {
            return Err(WsError::Incomplete);
        }
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(payload_len)
            .map_err(|_| WsError::MessageTooBig)?;
        payload.extend_from_slice(&buf[pos..end]);
        if let Some(key) = mask_key {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= key[i % 4];
            }
        }

        if opcode == WsOpcode::Close {
            if payload.len() == 1 {
                return Err(WsError::Protocol("1-byte close payload is illegal"));
            }
            if payload.len() >= 2 {
                let code = u16::from_be_bytes([payload[0], payload[1]]);
                if !WsCloseCode::is_valid_wire(code) {
                    return Err(WsError::InvalidCloseCode(code));
                }
                core::str::from_utf8(&payload[2..]).map_err(|_| WsError::InvalidUtf8)?;
            }
        }
        Ok((Self { fin, opcode, payload }, end))
    }
}

/// Complete reassembled WebSocket message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsMessage {
    /// Complete validated UTF-8 text message.
    Text(String),
    /// Complete binary message.
    Binary(Vec<u8>),
    /// Ping control frame payload.
    Ping(Vec<u8>),
    /// Pong control frame payload.
    Pong(Vec<u8>),
    /// Close control frame with optional status code and reason.
    Close(Option<WsCloseCode>, String),
}

/// Stateful fragment reassembler handling interleaved control frames and strict UTF-8.
#[derive(Clone, Debug)]
pub struct WsReassembler {
    max_message_bytes: usize,
    pending_kind: Option<WsOpcode>,
    pending_buf: Vec<u8>,
    utf8_valid_up_to: usize,
}

impl WsReassembler {
    /// Create a reassembler capping assembled messages at `max_message_bytes`.
    pub const fn new(max_message_bytes: usize) -> Self {
        Self {
            max_message_bytes,
            pending_kind: None,
            pending_buf: Vec::new(),
            utf8_valid_up_to: 0,
        }
    }

    /// Feed one decoded frame into the reassembler, returning a complete message when ready.
    pub fn push_frame(&mut self, frame: WsFrame) -> Result<Option<WsMessage>, WsError> {
        if frame.opcode.is_control() {
            if !frame.fin {
                return Err(WsError::Protocol("fragmented control frame"));
            }
            if frame.payload.len() > 125 {
                return Err(WsError::Protocol("control frame payload exceeds 125 bytes"));
            }
        }
        match frame.opcode {
            WsOpcode::Ping => Ok(Some(WsMessage::Ping(frame.payload))),
            WsOpcode::Pong => Ok(Some(WsMessage::Pong(frame.payload))),
            WsOpcode::Close => {
                if frame.payload.is_empty() {
                    return Ok(Some(WsMessage::Close(None, String::new())));
                }
                if frame.payload.len() == 1 {
                    return Err(WsError::Protocol("1-byte close payload is illegal"));
                }
                let code = u16::from_be_bytes([frame.payload[0], frame.payload[1]]);
                if !WsCloseCode::is_valid_wire(code) {
                    return Err(WsError::InvalidCloseCode(code));
                }
                let reason = core::str::from_utf8(&frame.payload[2..])
                    .map_err(|_| WsError::InvalidUtf8)?
                    .to_string();
                Ok(Some(WsMessage::Close(Some(WsCloseCode(code)), reason)))
            }
            WsOpcode::Continuation => {
                let kind = self
                    .pending_kind
                    .ok_or(WsError::Protocol("unexpected continuation frame"))?;
                if self
                    .pending_buf
                    .len()
                    .checked_add(frame.payload.len())
                    .map_or(true, |n| n > self.max_message_bytes)
                {
                    self.pending_kind = None;
                    self.pending_buf.clear();
                    self.utf8_valid_up_to = 0;
                    return Err(WsError::MessageTooBig);
                }
                self.pending_buf.extend_from_slice(&frame.payload);
                if kind == WsOpcode::Text {
                    match core::str::from_utf8(&self.pending_buf[self.utf8_valid_up_to..]) {
                        Ok(_) => self.utf8_valid_up_to = self.pending_buf.len(),
                        Err(err) => {
                            if frame.fin || err.error_len().is_some() {
                                self.pending_kind = None;
                                self.pending_buf.clear();
                                self.utf8_valid_up_to = 0;
                                return Err(WsError::InvalidUtf8);
                            }
                            self.utf8_valid_up_to += err.valid_up_to();
                        }
                    }
                }
                if !frame.fin {
                    return Ok(None);
                }
                self.pending_kind = None;
                self.utf8_valid_up_to = 0;
                let data = core::mem::take(&mut self.pending_buf);
                finish_data_message(kind, data).map(Some)
            }
            kind @ (WsOpcode::Text | WsOpcode::Binary) => {
                if self.pending_kind.is_some() {
                    return Err(WsError::Protocol("new data frame before FIN"));
                }
                if frame.payload.len() > self.max_message_bytes {
                    return Err(WsError::MessageTooBig);
                }
                if frame.fin {
                    return finish_data_message(kind, frame.payload).map(Some);
                }
                self.utf8_valid_up_to = 0;
                if kind == WsOpcode::Text {
                    match core::str::from_utf8(&frame.payload) {
                        Ok(_) => self.utf8_valid_up_to = frame.payload.len(),
                        Err(err) => {
                            if err.error_len().is_some() {
                                return Err(WsError::InvalidUtf8);
                            }
                            self.utf8_valid_up_to = err.valid_up_to();
                        }
                    }
                }
                self.pending_kind = Some(kind);
                self.pending_buf = frame.payload;
                Ok(None)
            }
        }
    }
}

fn finish_data_message(kind: WsOpcode, data: Vec<u8>) -> Result<WsMessage, WsError> {
    match kind {
        WsOpcode::Text => {
            let s = String::from_utf8(data).map_err(|_| WsError::InvalidUtf8)?;
            Ok(WsMessage::Text(s))
        }
        WsOpcode::Binary => Ok(WsMessage::Binary(data)),
        _ => Err(WsError::Protocol("unexpected data opcode")),
    }
}

/// Builds an RFC 6455 HTTP/1.1 client `Upgrade: websocket` handshake request.
pub fn ws_build_client_handshake(host: &str, path: &str, client_key: &str) -> Result<Vec<u8>, WsError> {
    for field in [host, path, client_key] {
        if field.is_empty() || field.bytes().any(|b| b <= 0x20 || b == 0x7f) {
            return Err(WsError::Protocol("invalid handshake header field"));
        }
    }
    let mut req = Vec::with_capacity(
        host.len()
            .saturating_add(path.len())
            .saturating_add(client_key.len())
            .saturating_add(128),
    );
    req.extend_from_slice(b"GET ");
    req.extend_from_slice(path.as_bytes());
    req.extend_from_slice(b" HTTP/1.1\r\nHost: ");
    req.extend_from_slice(host.as_bytes());
    req.extend_from_slice(b"\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ");
    req.extend_from_slice(client_key.as_bytes());
    req.extend_from_slice(b"\r\nSec-WebSocket-Version: 13\r\n\r\n");
    Ok(req)
}

/// Parses and validates an RFC 6455 server upgrade request without allocating.
pub fn ws_parse_server_handshake_borrowed(buf: &[u8], max_header_bytes: usize) -> Result<(&str, usize), WsError> {
    let Some(head_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        if buf.len() > max_header_bytes {
            return Err(WsError::MessageTooBig);
        }
        return Err(WsError::Incomplete);
    };
    if head_end > max_header_bytes {
        return Err(WsError::MessageTooBig);
    }
    let head = core::str::from_utf8(&buf[..head_end]).map_err(|_| WsError::InvalidUtf8)?;
    let mut lines = head.split("\r\n");
    let req_line = lines.next().ok_or(WsError::Protocol("missing request line"))?;
    if has_ctl_or_nul(req_line) {
        return Err(WsError::Protocol("control byte in request line"));
    }
    let mut sp = req_line.split(' ');
    let method = sp.next().unwrap_or("");
    let _target = sp
        .next()
        .filter(|s| !s.is_empty() && !s.bytes().any(|b| b <= 0x20 || b == 0x7f))
        .ok_or(WsError::Protocol("bad target"))?;
    let ver = sp.next().unwrap_or("");
    if method != "GET" || ver != "HTTP/1.1" || sp.next().is_some() {
        return Err(WsError::Protocol("WebSocket upgrade requires GET HTTP/1.1"));
    }
    let mut has_upgrade = false;
    let mut has_conn_upgrade = false;
    let mut has_ver_13 = false;
    let mut saw_ver = false;
    let mut key: Option<&str> = None;
    for line in lines {
        if has_ctl_or_nul(line) {
            return Err(WsError::Protocol("control byte in upgrade header"));
        }
        let (k, v) = line.split_once(':').ok_or(WsError::Protocol("malformed header"))?;
        if !is_valid_header_name(k) {
            return Err(WsError::Protocol("invalid header name"));
        }
        let val = trim_ows(v);
        if k.eq_ignore_ascii_case("upgrade") && val.eq_ignore_ascii_case("websocket") {
            has_upgrade = true;
        } else if k.eq_ignore_ascii_case("connection")
            && val.split(',').any(|t| trim_ows(t).eq_ignore_ascii_case("upgrade"))
        {
            has_conn_upgrade = true;
        } else if k.eq_ignore_ascii_case("sec-websocket-version") {
            if saw_ver {
                return Err(WsError::Protocol("duplicate Sec-WebSocket-Version"));
            }
            saw_ver = true;
            if val == "13" {
                has_ver_13 = true;
            }
        } else if k.eq_ignore_ascii_case("sec-websocket-key") {
            if key.is_some() {
                return Err(WsError::Protocol("duplicate Sec-WebSocket-Key"));
            }
            if val.is_empty() {
                return Err(WsError::Protocol("empty Sec-WebSocket-Key"));
            }
            key = Some(val);
        }
    }
    if !has_upgrade || !has_conn_upgrade || !has_ver_13 {
        return Err(WsError::Protocol("missing required WebSocket upgrade headers"));
    }
    let client_key = key.ok_or(WsError::Protocol("missing Sec-WebSocket-Key"))?;
    Ok((client_key, head_end + 4))
}

/// Parses and validates an RFC 6455 server upgrade request, returning `(client_key, consumed)`.
pub fn ws_parse_server_handshake(buf: &[u8], max_header_bytes: usize) -> Result<(String, usize), WsError> {
    let (client_key, consumed) = ws_parse_server_handshake_borrowed(buf, max_header_bytes)?;
    Ok((client_key.to_owned(), consumed))
}

/// Builds an RFC 6455 `101 Switching Protocols` server handshake response.
pub fn ws_build_server_handshake_response(client_key: &str) -> Vec<u8> {
    let accept = ws_accept_key_bytes(client_key);
    let prefix = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ";
    let suffix = b"\r\n\r\n";
    let mut out = Vec::with_capacity(prefix.len() + accept.len() + suffix.len());
    out.extend_from_slice(prefix);
    out.extend_from_slice(&accept);
    out.extend_from_slice(suffix);
    out
}

/// Verifies a server `101 Switching Protocols` handshake response against `expected_client_key`.
pub fn ws_verify_client_handshake_response(
    buf: &[u8],
    expected_client_key: &str,
    max_header_bytes: usize,
) -> Result<usize, WsError> {
    let Some(head_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        if buf.len() > max_header_bytes {
            return Err(WsError::MessageTooBig);
        }
        return Err(WsError::Incomplete);
    };
    if head_end > max_header_bytes {
        return Err(WsError::MessageTooBig);
    }
    let head = core::str::from_utf8(&buf[..head_end]).map_err(|_| WsError::InvalidUtf8)?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or(WsError::Protocol("missing status line"))?;
    if has_ctl_or_nul(status_line)
        || !(status_line == "HTTP/1.1 101" || status_line.starts_with("HTTP/1.1 101 "))
    {
        return Err(WsError::Protocol("expected HTTP/1.1 101 Switching Protocols"));
    }
    let expected = ws_accept_key_bytes(expected_client_key);
    let mut has_upgrade = false;
    let mut has_conn = false;
    let mut has_accept = false;
    let mut saw_accept = false;
    for line in lines {
        if has_ctl_or_nul(line) {
            return Err(WsError::Protocol("control byte in upgrade response header"));
        }
        let (k, v) = line.split_once(':').ok_or(WsError::Protocol("malformed header"))?;
        if !is_valid_header_name(k) {
            return Err(WsError::Protocol("invalid header name"));
        }
        let val = trim_ows(v);
        if k.eq_ignore_ascii_case("upgrade") && val.eq_ignore_ascii_case("websocket") {
            has_upgrade = true;
        } else if k.eq_ignore_ascii_case("connection")
            && val.split(',').any(|t| trim_ows(t).eq_ignore_ascii_case("upgrade"))
        {
            has_conn = true;
        } else if k.eq_ignore_ascii_case("sec-websocket-accept") {
            if saw_accept {
                return Err(WsError::Protocol("duplicate Sec-WebSocket-Accept"));
            }
            saw_accept = true;
            if val.as_bytes() == expected {
                has_accept = true;
            }
        }
    }
    if !has_upgrade || !has_conn || !has_accept {
        return Err(WsError::Protocol("invalid Sec-WebSocket-Accept or upgrade headers"));
    }
    Ok(head_end + 4)
}

/// Lifecycle state for RFC 6455 clean close handshake and reconnect management.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsSessionState {
    /// Active full-duplex connection.
    Open,
    /// Local peer sent a Close frame and is awaiting the peer's Close echo.
    ClosingSent,
    /// Remote peer sent a Close frame; local peer must echo Close and finish teardown.
    ClosingReceived,
    /// Clean or aborted close finished; ready for teardown or reconnect.
    Closed,
}

/// Bounded outbound WebSocket byte-budget queue enforcing backpressure.
#[derive(Clone, Debug)]
pub struct WsFlowControl {
    max_queued_bytes: usize,
    queued_bytes: usize,
}

impl WsFlowControl {
    /// Creates a flow controller allowing at most `max_queued_bytes` in flight.
    pub const fn new(max_queued_bytes: usize) -> Self {
        Self {
            max_queued_bytes,
            queued_bytes: 0,
        }
    }

    /// Reserves `n` bytes before enqueueing a frame; returns `false` when backpressured.
    pub fn try_reserve(&mut self, n: usize) -> bool {
        let Some(next) = self.queued_bytes.checked_add(n) else {
            return false;
        };
        if next > self.max_queued_bytes {
            return false;
        }
        self.queued_bytes = next;
        true
    }

    /// Releases `n` bytes after they have been written to the socket.
    pub fn release(&mut self, n: usize) {
        self.queued_bytes = self.queued_bytes.saturating_sub(n);
    }

    /// Currently queued bytes.
    pub const fn queued(&self) -> usize {
        self.queued_bytes
    }

    /// True if outbound queue is at capacity.
    pub const fn is_full(&self) -> bool {
        self.queued_bytes >= self.max_queued_bytes
    }
}

/// Stateful WebSocket session coordinating fragmentation, Ping/Pong, backpressure,
/// clean Close handshake, and reconnect state resets.
#[derive(Clone, Debug)]
pub struct WsSession {
    /// Current close-handshake state.
    pub state: WsSessionState,
    /// Outbound flow-control budget.
    pub flow: WsFlowControl,
    reassembler: WsReassembler,
    /// Monotonic generation incremented on each reconnect/reset.
    pub generation: u64,
}

impl WsSession {
    /// Creates an open session capping reassembled messages and queued outbound bytes.
    pub const fn new(max_message_bytes: usize, max_queued_bytes: usize) -> Self {
        Self {
            state: WsSessionState::Open,
            flow: WsFlowControl::new(max_queued_bytes),
            reassembler: WsReassembler::new(max_message_bytes),
            generation: 1,
        }
    }

    /// Resets session state for a clean reconnect, incrementing [`Self::generation`].
    pub fn reset_for_reconnect(&mut self, max_message_bytes: usize) {
        self.state = WsSessionState::Open;
        self.flow.queued_bytes = 0;
        self.reassembler = WsReassembler::new(max_message_bytes);
        self.generation = self.generation.saturating_add(1);
    }

    /// Processes an incoming decoded frame, returning `(message, optional_auto_reply_frame)`.
    /// Automatically produces `Pong` for `Ping` and echoes `Close` during clean close handshake.
    pub fn on_frame(&mut self, frame: WsFrame) -> Result<(Option<WsMessage>, Option<WsFrame>), WsError> {
        let Some(msg) = self.reassembler.push_frame(frame)? else {
            return Ok((None, None));
        };
        match &msg {
            WsMessage::Ping(payload) => Ok((
                Some(msg.clone()),
                Some(WsFrame {
                    fin: true,
                    opcode: WsOpcode::Pong,
                    payload: payload.clone(),
                }),
            )),
            WsMessage::Close(code, _) => {
                let reply = match self.state {
                    WsSessionState::Open => {
                        self.state = WsSessionState::Closed;
                        let payload = code
                            .map(|c| c.0.to_be_bytes().to_vec())
                            .unwrap_or_default();
                        Some(WsFrame {
                            fin: true,
                            opcode: WsOpcode::Close,
                            payload,
                        })
                    }
                    WsSessionState::ClosingSent => {
                        self.state = WsSessionState::Closed;
                        None
                    }
                    WsSessionState::ClosingReceived | WsSessionState::Closed => None,
                };
                Ok((Some(msg), reply))
            }
            _ => Ok((Some(msg), None)),
        }
    }

    /// Initiates a local clean close handshake and returns the outbound `Close` frame.
    pub fn initiate_close(&mut self, code: WsCloseCode, reason: &str) -> Result<WsFrame, WsError> {
        if !WsCloseCode::is_valid_wire(code.0) {
            return Err(WsError::InvalidCloseCode(code.0));
        }
        if reason.len() > 123 {
            return Err(WsError::Protocol("close frame exceeds 125 bytes"));
        }
        let mut payload = Vec::new();
        payload
            .try_reserve_exact(2 + reason.len())
            .map_err(|_| WsError::MessageTooBig)?;
        payload.extend_from_slice(&code.0.to_be_bytes());
        payload.extend_from_slice(reason.as_bytes());
        self.state = WsSessionState::ClosingSent;
        Ok(WsFrame {
            fin: true,
            opcode: WsOpcode::Close,
            payload,
        })
    }
}
