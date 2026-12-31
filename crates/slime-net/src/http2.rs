//! RFC 9113 HTTP/2 binary framing, stream state machine, connection & per-stream
//! `WINDOW_UPDATE` flow control, `SETTINGS`/`PING`/`RST_STREAM`/`GOAWAY`/`CONTINUATION`,
//! and strict `h2spec` protocol error enforcement.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use crate::hpack::{HpackDecoder, HpackEncoder, HpackError};

/// Mandatory HTTP/2 client connection preface (RFC 9113 §3.4).
pub const CLIENT_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// Default HTTP/2 initial flow-control window (65,535 bytes).
pub const DEFAULT_INITIAL_WINDOW: i64 = 65_535;

/// Default maximum HTTP/2 frame payload size (16,384 bytes).
pub const DEFAULT_MAX_FRAME_SIZE: usize = 16_384;

/// Maximum legal `SETTINGS_MAX_FRAME_SIZE` (16,777,215 bytes).
pub const MAX_ALLOWED_FRAME_SIZE: usize = 16_777_215;

/// Maximum buffered `HEADERS` + `CONTINUATION` block size (64 KiB) to prevent OOM DoS.
pub const MAX_HEADER_BLOCK_BYTES: usize = 64 * 1024;

/// Maximum local encoder dynamic table size even if peer advertises larger `SETTINGS_HEADER_TABLE_SIZE`.
pub const MAX_ENCODER_TABLE_SIZE: usize = 64 * 1024;

/// Maximum number of closed streams retained in [`H2Connection::streams`] (with empty buffers).
pub const MAX_RETAINED_CLOSED_STREAMS: usize = 128;

/// RFC 9113 §7 error codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum H2ErrorCode {
    /// Graceful shutdown (`0x0`).
    NoError = 0x0,
    /// Protocol violation (`0x1`).
    ProtocolError = 0x1,
    /// Internal error (`0x2`).
    InternalError = 0x2,
    /// Flow-control window violation (`0x3`).
    FlowControlError = 0x3,
    /// Stream closed (`0x5`).
    StreamClosed = 0x5,
    /// Frame size violation (`0x6`).
    FrameSizeError = 0x6,
    /// Stream refused (`0x7`).
    RefusedStream = 0x7,
    /// Cancelled (`0x8`).
    Cancel = 0x8,
    /// HPACK compression/decompression error (`0x9`).
    CompressionError = 0x9,
}

/// HTTP/2 connection or stream error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct H2Error {
    /// RFC 9113 numeric error code.
    pub code: H2ErrorCode,
    /// Optional stream identifier (`None` for connection errors).
    pub stream_id: Option<u32>,
    /// Human-readable reason.
    pub message: String,
}

impl H2Error {
    /// Construct a connection-level HTTP/2 error.
    pub fn conn(code: H2ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            stream_id: None,
            message: message.into(),
        }
    }

    /// Construct a stream-level HTTP/2 error.
    pub fn stream(code: H2ErrorCode, stream_id: u32, message: impl Into<String>) -> Self {
        Self {
            code,
            stream_id: Some(stream_id),
            message: message.into(),
        }
    }
}

impl From<HpackError> for H2Error {
    fn from(err: HpackError) -> Self {
        Self::conn(H2ErrorCode::CompressionError, err.to_string())
    }
}

impl fmt::Display for H2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.stream_id {
            Some(id) => write!(f, "H2 {:?} (stream {id}): {}", self.code, self.message),
            None => write!(f, "H2 {:?}: {}", self.code, self.message),
        }
    }
}

impl std::error::Error for H2Error {}

/// RFC 9113 §6 frame type codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum H2FrameType {
    /// `DATA` (`0x0`).
    Data = 0x0,
    /// `HEADERS` (`0x1`).
    Headers = 0x1,
    /// `PRIORITY` (`0x2`).
    Priority = 0x2,
    /// `RST_STREAM` (`0x3`).
    RstStream = 0x3,
    /// `SETTINGS` (`0x4`).
    Settings = 0x4,
    /// `PUSH_PROMISE` (`0x5`).
    PushPromise = 0x5,
    /// `PING` (`0x6`).
    Ping = 0x6,
    /// `GOAWAY` (`0x7`).
    GoAway = 0x7,
    /// `WINDOW_UPDATE` (`0x8`).
    WindowUpdate = 0x8,
    /// `CONTINUATION` (`0x9`).
    Continuation = 0x9,
}

impl H2FrameType {
    /// Decode wire frame type byte (returns `None` for unknown extension frames).
    pub fn from_wire(b: u8) -> Option<Self> {
        match b {
            0x0 => Some(Self::Data),
            0x1 => Some(Self::Headers),
            0x2 => Some(Self::Priority),
            0x3 => Some(Self::RstStream),
            0x4 => Some(Self::Settings),
            0x5 => Some(Self::PushPromise),
            0x6 => Some(Self::Ping),
            0x7 => Some(Self::GoAway),
            0x8 => Some(Self::WindowUpdate),
            0x9 => Some(Self::Continuation),
            _ => None,
        }
    }
}

/// 9-byte HTTP/2 frame header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct H2FrameHeader {
    /// Payload length (24-bit).
    pub length: usize,
    /// Frame type byte.
    pub frame_type: u8,
    /// Flags byte.
    pub flags: u8,
    /// 31-bit stream identifier.
    pub stream_id: u32,
}

impl H2FrameHeader {
    /// Encode as 9 big-endian wire bytes.
    pub fn encode(&self) -> [u8; 9] {
        let len = self.length as u32;
        let sid = self.stream_id & 0x7fff_ffff;
        [
            ((len >> 16) & 0xff) as u8,
            ((len >> 8) & 0xff) as u8,
            (len & 0xff) as u8,
            self.frame_type,
            self.flags,
            ((sid >> 24) & 0xff) as u8,
            ((sid >> 16) & 0xff) as u8,
            ((sid >> 8) & 0xff) as u8,
            (sid & 0xff) as u8,
        ]
    }

    /// Decode a 9-byte header enforcing `max_frame_size`.
    pub fn decode(buf: &[u8], max_frame_size: usize) -> Result<Self, H2Error> {
        if buf.len() < 9 {
            return Err(H2Error::conn(H2ErrorCode::FrameSizeError, "short frame header"));
        }
        let length = ((buf[0] as usize) << 16) | ((buf[1] as usize) << 8) | (buf[2] as usize);
        if length > max_frame_size {
            return Err(H2Error::conn(
                H2ErrorCode::FrameSizeError,
                format!("frame length {length} exceeds max {max_frame_size}"),
            ));
        }
        let stream_id = u32::from_be_bytes([buf[5] & 0x7f, buf[6], buf[7], buf[8]]);
        Ok(Self {
            length,
            frame_type: buf[3],
            flags: buf[4],
            stream_id,
        })
    }
}

/// Raw HTTP/2 frame with header and payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct H2Frame {
    /// 9-byte frame header.
    pub header: H2FrameHeader,
    /// Frame payload bytes.
    pub payload: Vec<u8>,
}

impl H2Frame {
    /// Serialize header + payload to wire bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(9 + self.payload.len());
        let mut h = self.header;
        h.length = self.payload.len();
        out.extend_from_slice(&h.encode());
        out.extend_from_slice(&self.payload);
        out
    }

    /// Decode one frame from `buf`, returning `(frame, bytes_consumed)`.
    pub fn decode(buf: &[u8], max_frame_size: usize) -> Result<(Self, usize), H2Error> {
        let header = H2FrameHeader::decode(buf, max_frame_size)?;
        let end = 9 + header.length;
        if buf.len() < end {
            return Err(H2Error::conn(H2ErrorCode::FrameSizeError, "truncated frame payload"));
        }
        Ok((
            Self {
                header,
                payload: buf[9..end].to_vec(),
            },
            end,
        ))
    }

    /// Construct a `SETTINGS` frame (or `SETTINGS` ACK when `settings` is empty and `ack == true`).
    pub fn settings(settings: &[(u16, u32)], ack: bool) -> Self {
        let mut payload = Vec::with_capacity(settings.len() * 6);
        for &(id, val) in settings {
            payload.extend_from_slice(&id.to_be_bytes());
            payload.extend_from_slice(&val.to_be_bytes());
        }
        Self {
            header: H2FrameHeader {
                length: payload.len(),
                frame_type: H2FrameType::Settings as u8,
                flags: if ack { 0x1 } else { 0x0 },
                stream_id: 0,
            },
            payload,
        }
    }

    /// Construct a `HEADERS` frame.
    pub fn headers(stream_id: u32, block: Vec<u8>, end_stream: bool, end_headers: bool) -> Self {
        let flags = (if end_stream { 0x1 } else { 0 }) | (if end_headers { 0x4 } else { 0 });
        Self {
            header: H2FrameHeader {
                length: block.len(),
                frame_type: H2FrameType::Headers as u8,
                flags,
                stream_id,
            },
            payload: block,
        }
    }

    /// Construct a `CONTINUATION` frame.
    pub fn continuation(stream_id: u32, block: Vec<u8>, end_headers: bool) -> Self {
        Self {
            header: H2FrameHeader {
                length: block.len(),
                frame_type: H2FrameType::Continuation as u8,
                flags: if end_headers { 0x4 } else { 0 },
                stream_id,
            },
            payload: block,
        }
    }

    /// Construct a `DATA` frame.
    pub fn data(stream_id: u32, payload: Vec<u8>, end_stream: bool) -> Self {
        Self {
            header: H2FrameHeader {
                length: payload.len(),
                frame_type: H2FrameType::Data as u8,
                flags: if end_stream { 0x1 } else { 0 },
                stream_id,
            },
            payload,
        }
    }

    /// Construct a `WINDOW_UPDATE` frame.
    pub fn window_update(stream_id: u32, increment: u32) -> Self {
        Self {
            header: H2FrameHeader {
                length: 4,
                frame_type: H2FrameType::WindowUpdate as u8,
                flags: 0,
                stream_id,
            },
            payload: (increment & 0x7fff_ffff).to_be_bytes().to_vec(),
        }
    }

    /// Construct a `PING` frame.
    pub fn ping(opaque: [u8; 8], ack: bool) -> Self {
        Self {
            header: H2FrameHeader {
                length: 8,
                frame_type: H2FrameType::Ping as u8,
                flags: if ack { 0x1 } else { 0 },
                stream_id: 0,
            },
            payload: opaque.to_vec(),
        }
    }

    /// Construct a `RST_STREAM` frame.
    pub fn rst_stream(stream_id: u32, code: H2ErrorCode) -> Self {
        Self {
            header: H2FrameHeader {
                length: 4,
                frame_type: H2FrameType::RstStream as u8,
                flags: 0,
                stream_id,
            },
            payload: (code as u32).to_be_bytes().to_vec(),
        }
    }

    /// Construct a `GOAWAY` frame.
    pub fn goaway(last_stream_id: u32, code: H2ErrorCode) -> Self {
        let mut payload = Vec::with_capacity(8);
        payload.extend_from_slice(&(last_stream_id & 0x7fff_ffff).to_be_bytes());
        payload.extend_from_slice(&(code as u32).to_be_bytes());
        Self {
            header: H2FrameHeader {
                length: 8,
                frame_type: H2FrameType::GoAway as u8,
                flags: 0,
                stream_id: 0,
            },
            payload,
        }
    }
}

/// RFC 9113 §5.1 stream lifecycle states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum H2StreamState {
    /// Unused stream.
    Idle,
    /// Open bidirectionally.
    Open,
    /// Remote sent `END_STREAM`.
    HalfClosedRemote,
    /// Local sent `END_STREAM`.
    HalfClosedLocal,
    /// Closed via `END_STREAM` on both sides or `RST_STREAM`.
    Closed,
}

/// Per-stream state and decoded request/response contents.
#[derive(Clone, Debug)]
pub struct H2Stream {
    /// Stream identifier.
    pub id: u32,
    /// Lifecycle state.
    pub state: H2StreamState,
    /// Remaining receive flow-control window for this stream.
    pub recv_window: i64,
    /// Remaining send flow-control window for this stream.
    pub send_window: i64,
    /// Decoded header pairs.
    pub headers: Vec<(String, String)>,
    /// Accumulated `DATA` payload bytes.
    pub data: Vec<u8>,
    got_final_headers: bool,
}

/// Event emitted when processing an inbound HTTP/2 frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum H2Event {
    /// Complete header list decoded (after any `CONTINUATION` frames).
    Headers {
        /// Target stream ID.
        stream_id: u32,
        /// Decoded headers.
        headers: Vec<(String, String)>,
        /// True if `END_STREAM` was set on the `HEADERS` frame.
        end_stream: bool,
    },
    /// Stream `DATA` payload received.
    Data {
        /// Target stream ID.
        stream_id: u32,
        /// Data bytes.
        bytes: Vec<u8>,
        /// True if `END_STREAM` was set.
        end_stream: bool,
    },
    /// Stream reset by peer.
    Reset {
        /// Reset stream ID.
        stream_id: u32,
        /// Error code.
        code: u32,
    },
    /// Peer initiated graceful or error shutdown.
    GoAway {
        /// Highest processed stream ID.
        last_stream_id: u32,
        /// Error code.
        code: u32,
    },
    /// Settings updated.
    SettingsUpdated,
}

/// Stateful RFC 9113 HTTP/2 connection engine (client or server).
pub struct H2Connection {
    /// True if acting as HTTP/2 server.
    pub is_server: bool,
    /// True once `CLIENT_PREFACE` has been verified (server side).
    pub preface_received: bool,
    /// Maximum inbound frame size.
    pub max_frame_size: usize,
    /// Initial stream window for newly opened streams.
    pub initial_window_size: i64,
    /// Connection-level receive flow-control window.
    pub conn_recv_window: i64,
    /// Connection-level send flow-control window.
    pub conn_send_window: i64,
    /// Highest stream ID accepted so far (server monotonic odd check).
    pub last_stream_id: u32,
    /// Active/closed stream table.
    pub streams: BTreeMap<u32, H2Stream>,
    /// HPACK encoder.
    pub encoder: HpackEncoder,
    /// HPACK decoder.
    pub decoder: HpackDecoder,
    /// Outbound control/response frames queued for writing.
    pub outbound: Vec<H2Frame>,
    closed_streams: VecDeque<u32>,
    pending_headers: Option<(u32, bool, Vec<u8>)>,
    goaway_received: bool,
}

impl H2Connection {
    /// Create a new HTTP/2 connection state machine.
    pub fn new(is_server: bool) -> Self {
        Self {
            is_server,
            preface_received: !is_server,
            max_frame_size: DEFAULT_MAX_FRAME_SIZE,
            initial_window_size: DEFAULT_INITIAL_WINDOW,
            conn_recv_window: DEFAULT_INITIAL_WINDOW,
            conn_send_window: DEFAULT_INITIAL_WINDOW,
            last_stream_id: 0,
            streams: BTreeMap::new(),
            encoder: HpackEncoder::new(4096),
            decoder: HpackDecoder::new(4096),
            outbound: Vec::new(),
            closed_streams: VecDeque::new(),
            pending_headers: None,
            goaway_received: false,
        }
    }

    /// Consume and validate the 24-byte `CLIENT_PREFACE` on a server connection.
    pub fn consume_preface<'a>(&mut self, buf: &'a [u8]) -> Result<&'a [u8], H2Error> {
        if self.preface_received {
            return Ok(buf);
        }
        if buf.len() < CLIENT_PREFACE.len() || &buf[..CLIENT_PREFACE.len()] != CLIENT_PREFACE {
            return Err(H2Error::conn(
                H2ErrorCode::ProtocolError,
                "invalid HTTP/2 client connection preface",
            ));
        }
        self.preface_received = true;
        self.outbound.push(H2Frame::settings(&[], false));
        Ok(&buf[CLIENT_PREFACE.len()..])
    }

    /// Queue a `HEADERS` frame encoded via HPACK and update stream lifecycle state.
    pub fn send_headers(
        &mut self,
        stream_id: u32,
        headers: &[(&str, &str)],
        end_stream: bool,
        huffman: bool,
    ) -> Result<(), H2Error> {
        if stream_id == 0 {
            return Err(H2Error::conn(
                H2ErrorCode::ProtocolError,
                "HEADERS stream_id must be non-zero",
            ));
        }
        if let Some(existing) = self.streams.get(&stream_id) {
            if matches!(
                existing.state,
                H2StreamState::HalfClosedLocal | H2StreamState::Closed
            ) {
                return Err(H2Error::stream(
                    H2ErrorCode::StreamClosed,
                    stream_id,
                    "send_headers on locally closed stream",
                ));
            }
        }
        let block = self.encoder.encode(headers, huffman);
        let entry = self.streams.entry(stream_id).or_insert_with(|| H2Stream {
            id: stream_id,
            state: H2StreamState::Open,
            recv_window: self.initial_window_size,
            send_window: self.initial_window_size,
            headers: Vec::new(),
            data: Vec::new(),
            got_final_headers: false,
        });
        let mut closed = false;
        if end_stream {
            entry.state = match entry.state {
                H2StreamState::HalfClosedRemote => {
                    closed = true;
                    H2StreamState::Closed
                }
                _ => H2StreamState::HalfClosedLocal,
            };
        }
        if closed {
            self.mark_stream_closed(stream_id);
        }
        if stream_id > self.last_stream_id {
            self.last_stream_id = stream_id;
        }
        self.outbound
            .push(H2Frame::headers(stream_id, block, end_stream, true));
        Ok(())
    }

    /// Queue a `DATA` frame respecting connection and per-stream send windows.
    pub fn send_data(
        &mut self,
        stream_id: u32,
        payload: Vec<u8>,
        end_stream: bool,
    ) -> Result<(), H2Error> {
        if payload.len() > self.max_frame_size {
            return Err(H2Error::conn(
                H2ErrorCode::FrameSizeError,
                "outbound DATA exceeds max_frame_size",
            ));
        }
        let n = payload.len() as i64;
        if self.conn_send_window < n {
            return Err(H2Error::conn(
                H2ErrorCode::FlowControlError,
                "connection send window exhausted",
            ));
        }
        let Some(stream) = self.streams.get_mut(&stream_id) else {
            return Err(H2Error::conn(
                H2ErrorCode::ProtocolError,
                "send_data on unknown stream",
            ));
        };
        if matches!(stream.state, H2StreamState::HalfClosedLocal | H2StreamState::Closed) {
            return Err(H2Error::stream(
                H2ErrorCode::StreamClosed,
                stream_id,
                "send_data on locally closed stream",
            ));
        }
        if stream.send_window < n {
            return Err(H2Error::stream(
                H2ErrorCode::FlowControlError,
                stream_id,
                "stream send window exhausted",
            ));
        }
        self.conn_send_window -= n;
        stream.send_window -= n;
        let mut closed = false;
        if end_stream {
            stream.state = match stream.state {
                H2StreamState::HalfClosedRemote => {
                    closed = true;
                    H2StreamState::Closed
                }
                _ => H2StreamState::HalfClosedLocal,
            };
        }
        if closed {
            self.mark_stream_closed(stream_id);
        }
        self.outbound
            .push(H2Frame::data(stream_id, payload, end_stream));
        Ok(())
    }

    /// Replenish connection (`stream_id == 0`) or stream receive window and queue `WINDOW_UPDATE`.
    pub fn replenish_recv_window(&mut self, stream_id: u32, inc: u32) -> Result<(), H2Error> {
        if inc == 0 {
            return Err(H2Error::conn(
                H2ErrorCode::ProtocolError,
                "WINDOW_UPDATE increment must be non-zero",
            ));
        }
        if stream_id == 0 {
            let next = self.conn_recv_window + i64::from(inc);
            if next > 0x7fff_ffff {
                return Err(H2Error::conn(
                    H2ErrorCode::FlowControlError,
                    "connection receive window overflow",
                ));
            }
            self.conn_recv_window = next;
        } else {
            let Some(stream) = self.streams.get_mut(&stream_id) else {
                return Err(H2Error::conn(
                    H2ErrorCode::ProtocolError,
                    "replenish on unknown stream",
                ));
            };
            let next = stream.recv_window + i64::from(inc);
            if next > 0x7fff_ffff {
                return Err(H2Error::stream(
                    H2ErrorCode::FlowControlError,
                    stream_id,
                    "stream receive window overflow",
                ));
            }
            stream.recv_window = next;
        }
        self.outbound.push(H2Frame::window_update(stream_id, inc));
        Ok(())
    }

    /// Drain all queued outbound frames into a contiguous wire buffer.
    pub fn drain_outbound(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        for frame in self.outbound.drain(..) {
            out.extend_from_slice(&frame.encode());
        }
        out
    }

    /// True if peer sent `GOAWAY`.
    pub fn is_goaway(&self) -> bool {
        self.goaway_received
    }

    /// Process one inbound [`H2Frame`] strictly following RFC 9113 state & flow rules.
    pub fn receive_frame(&mut self, frame: H2Frame) -> Result<Option<H2Event>, H2Error> {
        let h = frame.header;
        let ftype = H2FrameType::from_wire(h.frame_type);

        // RFC 9113 §6.10: while awaiting CONTINUATION, no other frame may interleave.
        if let Some((expected_sid, _, _)) = &self.pending_headers {
            if ftype != Some(H2FrameType::Continuation) || h.stream_id != *expected_sid {
                return Err(H2Error::conn(
                    H2ErrorCode::ProtocolError,
                    "expected CONTINUATION frame for open header block",
                ));
            }
        }

        match ftype {
            Some(H2FrameType::Settings) => {
                if h.stream_id != 0 {
                    return Err(H2Error::conn(
                        H2ErrorCode::ProtocolError,
                        "SETTINGS stream_id must be 0",
                    ));
                }
                if (h.flags & 0x1) != 0 {
                    if !frame.payload.is_empty() {
                        return Err(H2Error::conn(
                            H2ErrorCode::FrameSizeError,
                            "SETTINGS ACK must have empty payload",
                        ));
                    }
                    return Ok(Some(H2Event::SettingsUpdated));
                }
                if frame.payload.len() % 6 != 0 {
                    return Err(H2Error::conn(
                        H2ErrorCode::FrameSizeError,
                        "SETTINGS payload must be multiple of 6 bytes",
                    ));
                }
                for chunk in frame.payload.chunks_exact(6) {
                    let id = u16::from_be_bytes([chunk[0], chunk[1]]);
                    let val = u32::from_be_bytes([chunk[2], chunk[3], chunk[4], chunk[5]]);
                    match id {
                        0x1 => self
                            .encoder
                            .set_max_table_size((val as usize).min(MAX_ENCODER_TABLE_SIZE)),
                        0x4 => {
                            if val > 0x7fff_ffff {
                                return Err(H2Error::conn(
                                    H2ErrorCode::FlowControlError,
                                    "SETTINGS_INITIAL_WINDOW_SIZE > 2^31-1",
                                ));
                            }
                            let delta = i64::from(val) - self.initial_window_size;
                            self.initial_window_size = i64::from(val);
                            for s in self.streams.values_mut() {
                                let next = s.send_window + delta;
                                if next > 0x7fff_ffff {
                                    return Err(H2Error::conn(
                                        H2ErrorCode::FlowControlError,
                                        "stream send window overflow on SETTINGS update",
                                    ));
                                }
                                s.send_window = next;
                            }
                        }
                        0x5 => {
                            let sz = val as usize;
                            if !(DEFAULT_MAX_FRAME_SIZE..=MAX_ALLOWED_FRAME_SIZE).contains(&sz) {
                                return Err(H2Error::conn(
                                    H2ErrorCode::ProtocolError,
                                    "SETTINGS_MAX_FRAME_SIZE out of range",
                                ));
                            }
                            self.max_frame_size = sz;
                        }
                        _ => {}
                    }
                }
                self.outbound.push(H2Frame::settings(&[], true));
                Ok(Some(H2Event::SettingsUpdated))
            }
            Some(H2FrameType::Ping) => {
                if h.stream_id != 0 {
                    return Err(H2Error::conn(
                        H2ErrorCode::ProtocolError,
                        "PING stream_id must be 0",
                    ));
                }
                if frame.payload.len() != 8 {
                    return Err(H2Error::conn(
                        H2ErrorCode::FrameSizeError,
                        "PING payload must be 8 bytes",
                    ));
                }
                if (h.flags & 0x1) == 0 {
                    let mut opaque = [0u8; 8];
                    opaque.copy_from_slice(&frame.payload);
                    self.outbound.push(H2Frame::ping(opaque, true));
                }
                Ok(None)
            }
            Some(H2FrameType::WindowUpdate) => {
                if frame.payload.len() != 4 {
                    return Err(H2Error::conn(
                        H2ErrorCode::FrameSizeError,
                        "WINDOW_UPDATE payload must be 4 bytes",
                    ));
                }
                let inc = u32::from_be_bytes([
                    frame.payload[0] & 0x7f,
                    frame.payload[1],
                    frame.payload[2],
                    frame.payload[3],
                ]);
                if inc == 0 {
                    if h.stream_id == 0 {
                        return Err(H2Error::conn(
                            H2ErrorCode::ProtocolError,
                            "WINDOW_UPDATE increment must be non-zero",
                        ));
                    }
                    return Err(H2Error::stream(
                        H2ErrorCode::ProtocolError,
                        h.stream_id,
                        "stream WINDOW_UPDATE increment must be non-zero",
                    ));
                }
                if h.stream_id == 0 {
                    let next = self.conn_send_window + i64::from(inc);
                    if next > 0x7fff_ffff {
                        return Err(H2Error::conn(
                            H2ErrorCode::FlowControlError,
                            "connection flow-control window overflow",
                        ));
                    }
                    self.conn_send_window = next;
                } else if let Some(stream) = self.streams.get_mut(&h.stream_id) {
                    if stream.state == H2StreamState::Closed {
                        return Ok(None);
                    }
                    let next = stream.send_window + i64::from(inc);
                    if next > 0x7fff_ffff {
                        return Err(H2Error::stream(
                            H2ErrorCode::FlowControlError,
                            h.stream_id,
                            "stream flow-control window overflow",
                        ));
                    }
                    stream.send_window = next;
                } else if h.stream_id > self.last_stream_id {
                    return Err(H2Error::conn(
                        H2ErrorCode::ProtocolError,
                        "WINDOW_UPDATE on idle stream",
                    ));
                }
                Ok(None)
            }
            Some(H2FrameType::Headers) => {
                if h.stream_id == 0 {
                    return Err(H2Error::conn(
                        H2ErrorCode::ProtocolError,
                        "HEADERS stream_id must be non-zero",
                    ));
                }
                if self.is_server && (h.stream_id % 2) == 0 {
                    return Err(H2Error::conn(
                        H2ErrorCode::ProtocolError,
                        "client-initiated stream ID must be odd",
                    ));
                }
                let mut payload = frame.payload.as_slice();
                if (h.flags & 0x8) != 0 {
                    let Some(&pad_len) = payload.first() else {
                        return Err(H2Error::conn(H2ErrorCode::ProtocolError, "missing pad length"));
                    };
                    if usize::from(pad_len) >= payload.len() {
                        return Err(H2Error::conn(H2ErrorCode::ProtocolError, "invalid pad length"));
                    }
                    payload = &payload[1..payload.len() - usize::from(pad_len)];
                }
                if (h.flags & 0x20) != 0 {
                    if payload.len() < 5 {
                        return Err(H2Error::conn(
                            H2ErrorCode::FrameSizeError,
                            "HEADERS priority section truncated",
                        ));
                    }
                    let dep = u32::from_be_bytes([
                        payload[0] & 0x7f,
                        payload[1],
                        payload[2],
                        payload[3],
                    ]);
                    if dep == h.stream_id {
                        return Err(H2Error::stream(
                            H2ErrorCode::ProtocolError,
                            h.stream_id,
                            "stream cannot depend on itself",
                        ));
                    }
                    payload = &payload[5..];
                }
                if let Some(existing) = self.streams.get(&h.stream_id) {
                    if matches!(existing.state, H2StreamState::Closed | H2StreamState::HalfClosedRemote) {
                        return Err(H2Error::conn(
                            H2ErrorCode::StreamClosed,
                            "HEADERS on closed stream",
                        ));
                    }
                    if existing.got_final_headers && (h.flags & 0x1) == 0 {
                        return Err(H2Error::conn(
                            H2ErrorCode::ProtocolError,
                            "trailer HEADERS requires END_STREAM",
                        ));
                    }
                } else {
                    if !self.is_server {
                        return Err(H2Error::conn(
                            H2ErrorCode::ProtocolError,
                            "server cannot initiate stream via HEADERS",
                        ));
                    }
                    if h.stream_id <= self.last_stream_id {
                        return Err(H2Error::conn(
                            H2ErrorCode::ProtocolError,
                            "non-monotonic stream ID",
                        ));
                    }
                }
                let end_stream = (h.flags & 0x1) != 0;
                let end_headers = (h.flags & 0x4) != 0;
                if end_headers {
                    if payload.len() > MAX_HEADER_BLOCK_BYTES {
                        return Err(H2Error::conn(
                            H2ErrorCode::FrameSizeError,
                            "header block exceeds 64 KiB limit",
                        ));
                    }
                    self.finish_headers(h.stream_id, end_stream, payload)
                } else {
                    if payload.len() > MAX_HEADER_BLOCK_BYTES {
                        return Err(H2Error::conn(
                            H2ErrorCode::FrameSizeError,
                            "header block exceeds 64 KiB limit",
                        ));
                    }
                    self.pending_headers = Some((h.stream_id, end_stream, payload.to_vec()));
                    Ok(None)
                }
            }
            Some(H2FrameType::Continuation) => {
                let Some((expected_sid, end_stream, mut buf)) = self.pending_headers.take() else {
                    return Err(H2Error::conn(
                        H2ErrorCode::ProtocolError,
                        "unexpected CONTINUATION frame",
                    ));
                };
                if h.stream_id != expected_sid {
                    return Err(H2Error::conn(
                        H2ErrorCode::ProtocolError,
                        "CONTINUATION stream_id mismatch",
                    ));
                }
                if buf
                    .len()
                    .checked_add(frame.payload.len())
                    .map_or(true, |n| n > MAX_HEADER_BLOCK_BYTES)
                {
                    return Err(H2Error::conn(
                        H2ErrorCode::FrameSizeError,
                        "CONTINUATION header block exceeds 64 KiB limit",
                    ));
                }
                buf.extend_from_slice(&frame.payload);
                if (h.flags & 0x4) != 0 {
                    self.finish_headers(expected_sid, end_stream, &buf)
                } else {
                    self.pending_headers = Some((expected_sid, end_stream, buf));
                    Ok(None)
                }
            }
            Some(H2FrameType::Data) => {
                if h.stream_id == 0 {
                    return Err(H2Error::conn(
                        H2ErrorCode::ProtocolError,
                        "DATA stream_id must be non-zero",
                    ));
                }
                let flow_len = frame.payload.len() as i64;
                let mut payload = frame.payload.as_slice();
                if (h.flags & 0x8) != 0 {
                    let Some(&pad_len) = payload.first() else {
                        return Err(H2Error::conn(H2ErrorCode::ProtocolError, "missing pad length"));
                    };
                    if usize::from(pad_len) >= payload.len() {
                        return Err(H2Error::conn(H2ErrorCode::ProtocolError, "invalid pad length"));
                    }
                    payload = &payload[1..payload.len() - usize::from(pad_len)];
                }
                if self.conn_recv_window < flow_len {
                    return Err(H2Error::conn(
                        H2ErrorCode::FlowControlError,
                        "connection receive window exhausted",
                    ));
                }
                let Some(stream) = self.streams.get_mut(&h.stream_id) else {
                    return Err(H2Error::conn(
                        H2ErrorCode::ProtocolError,
                        "DATA on idle or unknown stream",
                    ));
                };
                if matches!(stream.state, H2StreamState::Closed | H2StreamState::HalfClosedRemote) {
                    return Err(H2Error::stream(
                        H2ErrorCode::StreamClosed,
                        h.stream_id,
                        "DATA on closed stream",
                    ));
                }
                if stream.recv_window < flow_len {
                    return Err(H2Error::stream(
                        H2ErrorCode::FlowControlError,
                        h.stream_id,
                        "stream receive window exhausted",
                    ));
                }
                self.conn_recv_window -= flow_len;
                stream.recv_window -= flow_len;
                stream.data.extend_from_slice(payload);
                let end_stream = (h.flags & 0x1) != 0;
                let mut closed = false;
                if end_stream {
                    stream.state = match stream.state {
                        H2StreamState::HalfClosedLocal => {
                            closed = true;
                            H2StreamState::Closed
                        }
                        _ => H2StreamState::HalfClosedRemote,
                    };
                }
                if closed {
                    self.mark_stream_closed(h.stream_id);
                }
                Ok(Some(H2Event::Data {
                    stream_id: h.stream_id,
                    bytes: payload.to_vec(),
                    end_stream,
                }))
            }
            Some(H2FrameType::Priority) => {
                if h.stream_id == 0 || frame.payload.len() != 5 {
                    return Err(H2Error::conn(
                        H2ErrorCode::FrameSizeError,
                        "invalid PRIORITY frame",
                    ));
                }
                let dep = u32::from_be_bytes([
                    frame.payload[0] & 0x7f,
                    frame.payload[1],
                    frame.payload[2],
                    frame.payload[3],
                ]);
                if dep == h.stream_id {
                    return Err(H2Error::stream(
                        H2ErrorCode::ProtocolError,
                        h.stream_id,
                        "PRIORITY self-dependency",
                    ));
                }
                Ok(None)
            }
            Some(H2FrameType::RstStream) => {
                if h.stream_id == 0 || frame.payload.len() != 4 {
                    return Err(H2Error::conn(
                        H2ErrorCode::FrameSizeError,
                        "invalid RST_STREAM frame",
                    ));
                }
                let Some(stream) = self.streams.get_mut(&h.stream_id) else {
                    if (h.stream_id & 1) == 1 && h.stream_id <= self.last_stream_id {
                        return Ok(None);
                    }
                    return Err(H2Error::conn(
                        H2ErrorCode::ProtocolError,
                        "RST_STREAM on idle stream",
                    ));
                };
                let was_closed = stream.state == H2StreamState::Closed;
                stream.state = H2StreamState::Closed;
                if !was_closed {
                    self.mark_stream_closed(h.stream_id);
                }
                let code = u32::from_be_bytes([
                    frame.payload[0],
                    frame.payload[1],
                    frame.payload[2],
                    frame.payload[3],
                ]);
                Ok(Some(H2Event::Reset {
                    stream_id: h.stream_id,
                    code,
                }))
            }
            Some(H2FrameType::GoAway) => {
                if h.stream_id != 0 || frame.payload.len() < 8 {
                    return Err(H2Error::conn(
                        H2ErrorCode::FrameSizeError,
                        "invalid GOAWAY frame",
                    ));
                }
                self.goaway_received = true;
                let last_stream_id = u32::from_be_bytes([
                    frame.payload[0] & 0x7f,
                    frame.payload[1],
                    frame.payload[2],
                    frame.payload[3],
                ]);
                let code = u32::from_be_bytes([
                    frame.payload[4],
                    frame.payload[5],
                    frame.payload[6],
                    frame.payload[7],
                ]);
                Ok(Some(H2Event::GoAway {
                    last_stream_id,
                    code,
                }))
            }
            Some(H2FrameType::PushPromise) => Err(H2Error::conn(
                H2ErrorCode::ProtocolError,
                "PUSH_PROMISE is disabled on this endpoint",
            )),
            None => Ok(None), // RFC 9113 §4.1: ignore unknown extension frames outside CONTINUATION.
        }
    }

    fn finish_headers(
        &mut self,
        stream_id: u32,
        end_stream: bool,
        block: &[u8],
    ) -> Result<Option<H2Event>, H2Error> {
        let headers = self.decoder.decode(block)?;
        let is_trailer = self
            .streams
            .get(&stream_id)
            .is_some_and(|s| s.got_final_headers);
        validate_h2_headers(&headers, self.is_server, is_trailer)?;
        let is_1xx = !self.is_server
            && !is_trailer
            && headers
                .iter()
                .find(|(k, _)| k == ":status")
                .is_some_and(|(_, v)| v.starts_with('1'));
        if is_1xx && end_stream {
            return Err(H2Error::conn(
                H2ErrorCode::ProtocolError,
                "informational 1xx response cannot set END_STREAM",
            ));
        }
        if stream_id > self.last_stream_id {
            self.last_stream_id = stream_id;
        }
        let state = if end_stream {
            H2StreamState::HalfClosedRemote
        } else {
            H2StreamState::Open
        };
        let entry = self.streams.entry(stream_id).or_insert_with(|| H2Stream {
            id: stream_id,
            state,
            recv_window: self.initial_window_size,
            send_window: self.initial_window_size,
            headers: Vec::new(),
            data: Vec::new(),
            got_final_headers: false,
        });
        let mut closed = false;
        entry.state = if end_stream {
            match entry.state {
                H2StreamState::HalfClosedLocal => {
                    closed = true;
                    H2StreamState::Closed
                }
                _ => H2StreamState::HalfClosedRemote,
            }
        } else {
            entry.state
        };
        if closed {
            self.mark_stream_closed(stream_id);
        } else {
            if !is_1xx {
                entry.got_final_headers = true;
            }
            entry.headers = headers.clone();
        }
        Ok(Some(H2Event::Headers {
            stream_id,
            headers,
            end_stream,
        }))
    }

    /// Free payload buffers on a closed stream and evict oldest closed entries past the cap.
    fn mark_stream_closed(&mut self, stream_id: u32) {
        if let Some(stream) = self.streams.get_mut(&stream_id) {
            stream.state = H2StreamState::Closed;
            stream.data = Vec::new();
            stream.headers = Vec::new();
        }
        self.closed_streams.push_back(stream_id);
        while self.closed_streams.len() > MAX_RETAINED_CLOSED_STREAMS {
            let Some(old_id) = self.closed_streams.pop_front() else {
                break;
            };
            if self
                .streams
                .get(&old_id)
                .is_some_and(|s| s.state == H2StreamState::Closed)
            {
                self.streams.remove(&old_id);
            }
        }
    }
}

pub(crate) fn validate_h2_headers(
    headers: &[(String, String)],
    is_server: bool,
    is_trailer: bool,
) -> Result<(), H2Error> {
    let mut saw_regular = false;
    let mut seen_pseudos: u8 = 0;
    let mut is_connect = false;
    for (name, value) in headers {
        let name_body = name.strip_prefix(':').unwrap_or(name.as_str());
        if !crate::http1::is_valid_header_name(name_body)
            || name_body.bytes().any(|b| b.is_ascii_uppercase())
            || crate::http1::has_ctl_or_nul(value)
            || value.starts_with([' ', '\t'])
            || value.ends_with([' ', '\t'])
        {
            return Err(H2Error::conn(
                H2ErrorCode::ProtocolError,
                "invalid HTTP/2 header name or value",
            ));
        }
        if name.starts_with(':') {
            if is_trailer || saw_regular {
                return Err(H2Error::conn(
                    H2ErrorCode::ProtocolError,
                    "pseudo-header out of order or in trailer",
                ));
            }
            let bit = if is_server {
                match name.as_str() {
                    ":method" => {
                        if value.is_empty() {
                            0u8
                        } else {
                            if value == "CONNECT" {
                                is_connect = true;
                            }
                            1u8
                        }
                    }
                    ":scheme" => if value.is_empty() { 0u8 } else { 2u8 },
                    ":authority" => 4u8,
                    ":path" => if value.is_empty() { 0u8 } else { 8u8 },
                    _ => 0u8,
                }
            } else if name == ":status"
                && value.len() == 3
                && value.bytes().all(|b| b.is_ascii_digit())
                && value.parse::<u16>().is_ok_and(|c| (100..=599).contains(&c))
            {
                16u8
            } else {
                0u8
            };
            if bit == 0 || (seen_pseudos & bit) != 0 {
                return Err(H2Error::conn(
                    H2ErrorCode::ProtocolError,
                    "invalid or duplicate HTTP/2 pseudo-header",
                ));
            }
            seen_pseudos |= bit;
        } else {
            saw_regular = true;
            if matches!(
                name.as_str(),
                "connection" | "keep-alive" | "proxy-connection" | "transfer-encoding" | "upgrade"
            ) {
                return Err(H2Error::conn(
                    H2ErrorCode::ProtocolError,
                    "forbidden connection-specific HTTP/2 header",
                ));
            }
            if name == "te" && value != "trailers" {
                return Err(H2Error::conn(
                    H2ErrorCode::ProtocolError,
                    "HTTP/2 TE header may only contain trailers",
                ));
            }
        }
    }
    if !is_trailer {
        if is_server {
            if (seen_pseudos & 1) == 0 || (!is_connect && (seen_pseudos & 10) != 10) {
                return Err(H2Error::conn(
                    H2ErrorCode::ProtocolError,
                    "missing required HTTP/2 request pseudo-header",
                ));
            }
        } else if (seen_pseudos & 16) == 0 {
            return Err(H2Error::conn(
                H2ErrorCode::ProtocolError,
                "missing required HTTP/2 :status pseudo-header",
            ));
        }
    }
    Ok(())
}
