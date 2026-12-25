//! RFC 6455 WebSocket handshake (`Sec-WebSocket-Accept`), frame codec with masking,
//! fragmentation reassembly, strict UTF-8 validation, control-frame invariants,
//! and Autobahn-style conformance checks.

use std::fmt;

use crate::crypto::{base64_encode, sha1};

/// RFC 6455 WebSocket handshake GUID.
pub const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Compute the RFC 6455 `Sec-WebSocket-Accept` header value from `Sec-WebSocket-Key`.
pub fn ws_accept_key(client_key: &str) -> String {
    let mut combined = String::with_capacity(client_key.trim().len() + WS_GUID.len());
    combined.push_str(client_key.trim());
    combined.push_str(WS_GUID);
    base64_encode(&sha1(combined.as_bytes()))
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
        let mut out = Vec::with_capacity(self.payload.len() + 14);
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
        out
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
        let mut payload = buf[pos..end].to_vec();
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
                std::str::from_utf8(&payload[2..]).map_err(|_| WsError::InvalidUtf8)?;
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
}

impl WsReassembler {
    /// Create a reassembler capping assembled messages at `max_message_bytes`.
    pub const fn new(max_message_bytes: usize) -> Self {
        Self {
            max_message_bytes,
            pending_kind: None,
            pending_buf: Vec::new(),
        }
    }

    /// Feed one decoded frame into the reassembler, returning a complete message when ready.
    pub fn push_frame(&mut self, frame: WsFrame) -> Result<Option<WsMessage>, WsError> {
        if frame.opcode.is_control() && frame.payload.len() > 125 {
            return Err(WsError::Protocol("control frame payload exceeds 125 bytes"));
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
                let reason = std::str::from_utf8(&frame.payload[2..])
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
                    return Err(WsError::MessageTooBig);
                }
                self.pending_buf.extend_from_slice(&frame.payload);
                if !frame.fin {
                    return Ok(None);
                }
                self.pending_kind = None;
                let data = std::mem::take(&mut self.pending_buf);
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
