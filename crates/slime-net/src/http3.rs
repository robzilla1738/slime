//! RFC 9114 HTTP/3 framing, unidirectional control/QPACK streams, SETTINGS validation,
//! GOAWAY draining, header validation, and QPACK-backed request/response state machine.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use crate::http2::validate_h2_headers;
use crate::qpack::{QpackDecoder, QpackEncoder, QpackError};
use crate::quic::{decode_varint, encode_varint, QuicError};

/// Unidirectional HTTP/3 stream type: Control (`0x00`, RFC 9114 §6.2.1).
pub const H3_STREAM_CONTROL: u64 = 0x00;
/// Unidirectional HTTP/3 stream type: Push (`0x01`, RFC 9114 §6.2.2).
pub const H3_STREAM_PUSH: u64 = 0x01;
/// Unidirectional HTTP/3 stream type: QPACK Encoder (`0x02`, RFC 9204 §4.2).
pub const H3_STREAM_QPACK_ENCODER: u64 = 0x02;
/// Unidirectional HTTP/3 stream type: QPACK Decoder (`0x03`, RFC 9204 §4.2).
pub const H3_STREAM_QPACK_DECODER: u64 = 0x03;

/// RFC 9114 §8.1 HTTP/3 error codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum H3ErrorCode {
    /// Graceful shutdown (`0x0100`).
    NoError = 0x0100,
    /// General protocol error (`0x0101`).
    GeneralProtocolError = 0x0101,
    /// Internal error (`0x0102`).
    InternalError = 0x0102,
    /// Duplicate or illegal unidirectional stream (`0x0103`).
    StreamCreationError = 0x0103,
    /// Frame unexpected in current state or stream (`0x0105`).
    FrameUnexpected = 0x0105,
    /// Malformed frame payload (`0x0106`).
    FrameError = 0x0106,
    /// Excessively large field section or ID error (`0x0108`).
    IdError = 0x0108,
    /// Invalid or duplicate `SETTINGS` (`0x0109`).
    SettingsError = 0x0109,
    /// Missing control or QPACK critical stream (`0x010a`).
    MissingSettings = 0x010a,
    /// Invalid HTTP message semantics (`0x010e`).
    MessageError = 0x010e,
    /// QPACK decompression failure (`0x0200`).
    QpackDecompressionFailed = 0x0200,
    /// QPACK encoder stream failure (`0x0201`).
    QpackEncoderStreamError = 0x0201,
    /// QPACK decoder stream failure (`0x0202`).
    QpackDecoderStreamError = 0x0202,
}

/// HTTP/3 protocol error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct H3Error {
    /// RFC 9114 error code.
    pub code: H3ErrorCode,
    /// Human-readable description.
    pub message: String,
}

impl H3Error {
    /// Construct a new HTTP/3 error.
    pub fn new(code: H3ErrorCode, msg: impl Into<String>) -> Self {
        Self {
            code,
            message: msg.into(),
        }
    }
}

impl From<QuicError> for H3Error {
    fn from(err: QuicError) -> Self {
        Self::new(H3ErrorCode::FrameError, err.to_string())
    }
}

impl From<QpackError> for H3Error {
    fn from(err: QpackError) -> Self {
        Self::new(H3ErrorCode::QpackDecompressionFailed, err.to_string())
    }
}

impl fmt::Display for H3Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "H3({:?}): {}", self.code, self.message)
    }
}

impl std::error::Error for H3Error {}

/// HTTP/3 `SETTINGS` parameters (RFC 9114 §7.2.4.1 & RFC 9204 §5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct H3Settings {
    /// `SETTINGS_QPACK_MAX_TABLE_CAPACITY` (`0x01`).
    pub qpack_max_table_capacity: usize,
    /// `SETTINGS_MAX_FIELD_SECTION_SIZE` (`0x06`).
    pub max_field_section_size: usize,
    /// `SETTINGS_QPACK_BLOCKED_STREAMS` (`0x07`).
    pub qpack_blocked_streams: usize,
}

impl Default for H3Settings {
    fn default() -> Self {
        Self {
            qpack_max_table_capacity: 4096,
            max_field_section_size: 64 * 1024,
            qpack_blocked_streams: 16,
        }
    }
}

/// Decoded RFC 9114 §7.2 HTTP/3 frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum H3Frame {
    /// `DATA` (`0x00`).
    Data(Vec<u8>),
    /// `HEADERS` (`0x01`) containing QPACK-encoded field section.
    Headers(Vec<u8>),
    /// `CANCEL_PUSH` (`0x03`).
    CancelPush(u64),
    /// `SETTINGS` (`0x04`).
    Settings(H3Settings),
    /// `PUSH_PROMISE` (`0x05`).
    PushPromise {
        /// Push ID.
        push_id: u64,
        /// Encoded field section.
        encoded_headers: Vec<u8>,
    },
    /// `GOAWAY` (`0x07`).
    Goaway(u64),
    /// `MAX_PUSH_ID` (`0x0d`).
    MaxPushId(u64),
    /// Unknown extension or GREASE frame (safely ignored per RFC 9114 §7.2.8).
    Unknown {
        /// Frame type ID.
        frame_type: u64,
        /// Opaque payload.
        payload: Vec<u8>,
    },
}

impl H3Frame {
    /// Encode this frame into `out` using RFC 9000 varint type and length.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), H3Error> {
        let mut payload = Vec::new();
        let ftype = match self {
            Self::Data(b) => {
                payload.extend_from_slice(b);
                0x00
            }
            Self::Headers(b) => {
                payload.extend_from_slice(b);
                0x01
            }
            Self::CancelPush(id) => {
                encode_varint(&mut payload, *id)?;
                0x03
            }
            Self::Settings(s) => {
                encode_varint(&mut payload, 0x01)?;
                encode_varint(&mut payload, s.qpack_max_table_capacity as u64)?;
                encode_varint(&mut payload, 0x06)?;
                encode_varint(&mut payload, s.max_field_section_size as u64)?;
                encode_varint(&mut payload, 0x07)?;
                encode_varint(&mut payload, s.qpack_blocked_streams as u64)?;
                0x04
            }
            Self::PushPromise {
                push_id,
                encoded_headers,
            } => {
                encode_varint(&mut payload, *push_id)?;
                payload.extend_from_slice(encoded_headers);
                0x05
            }
            Self::Goaway(id) => {
                encode_varint(&mut payload, *id)?;
                0x07
            }
            Self::MaxPushId(id) => {
                encode_varint(&mut payload, *id)?;
                0x0d
            }
            Self::Unknown { frame_type, payload: p } => {
                payload.extend_from_slice(p);
                *frame_type
            }
        };
        encode_varint(out, ftype)?;
        encode_varint(out, payload.len() as u64)?;
        out.extend_from_slice(&payload);
        Ok(())
    }

    /// Try decoding one complete HTTP/3 frame from `buf`.
    /// Returns `Ok(None)` when more bytes are needed.
    pub fn decode_one(buf: &[u8]) -> Result<Option<(Self, usize)>, H3Error> {
        let mut pos = 0usize;
        let ftype = match decode_varint(buf, &mut pos) {
            Ok(v) => v,
            Err(QuicError::Truncated) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let flen = match decode_varint(buf, &mut pos) {
            Ok(v) => v as usize,
            Err(QuicError::Truncated) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let end = pos
            .checked_add(flen)
            .ok_or_else(|| H3Error::new(H3ErrorCode::FrameError, "frame length overflow"))?;
        if end > buf.len() {
            return Ok(None);
        }
        let p = &buf[pos..end];
        let frame = match ftype {
            // Reserved HTTP/2 frame types MUST be rejected (RFC 9114 §7.2.8).
            0x02 | 0x06 | 0x08 | 0x09 => {
                return Err(H3Error::new(
                    H3ErrorCode::FrameUnexpected,
                    "reserved HTTP/2 frame type forbidden in HTTP/3",
                ));
            }
            0x00 => Self::Data(p.to_vec()),
            0x01 => Self::Headers(p.to_vec()),
            0x03 => {
                let mut q = 0usize;
                let id = decode_varint(p, &mut q)?;
                if q != p.len() {
                    return Err(H3Error::new(H3ErrorCode::FrameError, "trailing CANCEL_PUSH bytes"));
                }
                Self::CancelPush(id)
            }
            0x04 => Self::Settings(decode_settings(p)?),
            0x05 => {
                let mut q = 0usize;
                let push_id = decode_varint(p, &mut q)?;
                Self::PushPromise {
                    push_id,
                    encoded_headers: p[q..].to_vec(),
                }
            }
            0x07 => {
                let mut q = 0usize;
                let id = decode_varint(p, &mut q)?;
                if q != p.len() {
                    return Err(H3Error::new(H3ErrorCode::FrameError, "trailing GOAWAY bytes"));
                }
                Self::Goaway(id)
            }
            0x0d => {
                let mut q = 0usize;
                let id = decode_varint(p, &mut q)?;
                if q != p.len() {
                    return Err(H3Error::new(H3ErrorCode::FrameError, "trailing MAX_PUSH_ID bytes"));
                }
                Self::MaxPushId(id)
            }
            other => Self::Unknown {
                frame_type: other,
                payload: p.to_vec(),
            },
        };
        Ok(Some((frame, end)))
    }
}

fn decode_settings(p: &[u8]) -> Result<H3Settings, H3Error> {
    let mut pos = 0usize;
    let mut seen: Vec<u64> = Vec::new();
    let mut out = H3Settings {
        qpack_max_table_capacity: 0,
        max_field_section_size: 64 * 1024,
        qpack_blocked_streams: 0,
    };
    while pos < p.len() {
        let id = decode_varint(p, &mut pos)?;
        let val = decode_varint(p, &mut pos)?;
        // Reserved HTTP/2 setting identifiers MUST fail (RFC 9114 §7.2.4.1).
        if matches!(id, 0x02..=0x05) {
            return Err(H3Error::new(
                H3ErrorCode::SettingsError,
                "reserved HTTP/2 setting identifier in HTTP/3",
            ));
        }
        if seen.contains(&id) {
            return Err(H3Error::new(
                H3ErrorCode::SettingsError,
                "duplicate HTTP/3 setting identifier",
            ));
        }
        seen.push(id);
        match id {
            0x01 => out.qpack_max_table_capacity = val as usize,
            0x06 => out.max_field_section_size = val as usize,
            0x07 => out.qpack_blocked_streams = val as usize,
            _ => {}
        }
    }
    Ok(out)
}

/// High-level event produced by [`H3Connection`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum H3Event {
    /// Peer `SETTINGS` received on control stream.
    Settings(H3Settings),
    /// Complete validated header block (`HEADERS` or trailers) decoded on `stream_id`.
    Headers {
        /// Request/response bidirectional stream ID.
        stream_id: u64,
        /// Decoded header pairs.
        headers: Vec<(String, String)>,
        /// True when stream FIN accompanied this frame.
        end_stream: bool,
        /// True when frame carries trailers after final headers.
        is_trailer: bool,
    },
    /// `DATA` payload received on `stream_id`.
    Data {
        /// Request/response bidirectional stream ID.
        stream_id: u64,
        /// Body bytes.
        data: Vec<u8>,
        /// True when stream FIN accompanied this frame.
        end_stream: bool,
    },
    /// Peer sent `GOAWAY(id)`.
    Goaway(u64),
}

#[derive(Clone, Debug, Default)]
struct ReqStreamState {
    buf: Vec<u8>,
    got_final_headers: bool,
    got_trailer: bool,
    fin_seen: bool,
    blocked_header_block: Option<Vec<u8>>,
}

/// HTTP/3 client or server protocol engine decoupled from the underlying QUIC transport.
#[derive(Debug)]
pub struct H3Connection {
    is_server: bool,
    local_settings: H3Settings,
    peer_settings: Option<H3Settings>,
    encoder: QpackEncoder,
    decoder: QpackDecoder,
    local_control_stream: Option<u64>,
    local_qpack_enc_stream: Option<u64>,
    local_qpack_dec_stream: Option<u64>,
    peer_control_stream: Option<u64>,
    peer_qpack_enc_stream: Option<u64>,
    peer_qpack_dec_stream: Option<u64>,
    uni_types: BTreeMap<u64, u64>,
    uni_bufs: BTreeMap<u64, Vec<u8>>,
    bidi_streams: BTreeMap<u64, ReqStreamState>,
    goaway_received: Option<u64>,
    pending_out: VecDeque<(u64, Vec<u8>, bool)>,
}

impl H3Connection {
    /// Construct an HTTP/3 client or server connection with explicit `local_settings`.
    pub fn new(is_server: bool, local_settings: H3Settings) -> Self {
        Self {
            is_server,
            local_settings,
            peer_settings: None,
            encoder: QpackEncoder::new(0),
            decoder: QpackDecoder::new(
                local_settings.qpack_max_table_capacity,
                local_settings.qpack_blocked_streams,
            ),
            local_control_stream: None,
            local_qpack_enc_stream: None,
            local_qpack_dec_stream: None,
            peer_control_stream: None,
            peer_qpack_enc_stream: None,
            peer_qpack_dec_stream: None,
            uni_types: BTreeMap::new(),
            uni_bufs: BTreeMap::new(),
            bidi_streams: BTreeMap::new(),
            goaway_received: None,
            pending_out: VecDeque::new(),
        }
    }

    /// Initialize local Control, QPACK Encoder, and QPACK Decoder unidirectional streams.
    pub fn start(&mut self, ctrl_sid: u64, enc_sid: u64, dec_sid: u64) -> Result<(), H3Error> {
        self.local_control_stream = Some(ctrl_sid);
        self.local_qpack_enc_stream = Some(enc_sid);
        self.local_qpack_dec_stream = Some(dec_sid);

        let mut ctrl = Vec::new();
        encode_varint(&mut ctrl, H3_STREAM_CONTROL)?;
        H3Frame::Settings(self.local_settings).encode(&mut ctrl)?;
        self.pending_out.push_back((ctrl_sid, ctrl, false));

        let mut enc = Vec::new();
        encode_varint(&mut enc, H3_STREAM_QPACK_ENCODER)?;
        self.pending_out.push_back((enc_sid, enc, false));

        let mut dec = Vec::new();
        encode_varint(&mut dec, H3_STREAM_QPACK_DECODER)?;
        self.pending_out.push_back((dec_sid, dec, false));
        Ok(())
    }

    /// Peer settings once received on the control stream.
    pub fn peer_settings(&self) -> Option<H3Settings> {
        self.peer_settings
    }

    /// Queue outgoing HTTP/3 `HEADERS` (and optional `fin`) on bidirectional `stream_id`.
    pub fn send_headers(
        &mut self,
        stream_id: u64,
        headers: &[(String, String)],
        end_stream: bool,
    ) -> Result<(), H3Error> {
        validate_h2_headers(headers, !self.is_server, false)
            .map_err(|e| H3Error::new(H3ErrorCode::MessageError, e.message))?;
        let encoded = self.encoder.encode_field_section(headers);
        if !encoded.encoder_stream.is_empty() {
            if let Some(es) = self.local_qpack_enc_stream {
                self.pending_out.push_back((es, encoded.encoder_stream, false));
            }
        }
        let mut frame = Vec::new();
        H3Frame::Headers(encoded.header_block).encode(&mut frame)?;
        self.pending_out.push_back((stream_id, frame, end_stream));
        Ok(())
    }

    /// Queue an HTTP/3 `DATA` frame (and optional `fin`) on bidirectional `stream_id`.
    pub fn send_data(&mut self, stream_id: u64, data: &[u8], end_stream: bool) -> Result<(), H3Error> {
        let mut frame = Vec::new();
        if !data.is_empty() {
            H3Frame::Data(data.to_vec()).encode(&mut frame)?;
        }
        self.pending_out.push_back((stream_id, frame, end_stream));
        Ok(())
    }

    /// Queue an HTTP/3 `GOAWAY(id)` frame on the local control stream.
    pub fn send_goaway(&mut self, id: u64) -> Result<(), H3Error> {
        let Some(ctrl) = self.local_control_stream else {
            return Err(H3Error::new(H3ErrorCode::InternalError, "control stream not started"));
        };
        let mut frame = Vec::new();
        H3Frame::Goaway(id).encode(&mut frame)?;
        self.pending_out.push_back((ctrl, frame, false));
        Ok(())
    }

    /// Drain queued `(stream_id, bytes, fin)` chunks to send over QUIC.
    pub fn poll_out(&mut self) -> Vec<(u64, Vec<u8>, bool)> {
        self.pending_out.drain(..).collect()
    }

    /// Feed incoming QUIC stream data into HTTP/3 and return decoded events.
    pub fn on_stream_data(
        &mut self,
        stream_id: u64,
        data: &[u8],
        fin: bool,
    ) -> Result<Vec<H3Event>, H3Error> {
        let is_uni = (stream_id & 0x02) != 0;
        if is_uni {
            return self.on_uni_stream(stream_id, data, fin);
        }
        let st = self.bidi_streams.entry(stream_id).or_default();
        st.buf.extend_from_slice(data);
        if fin {
            st.fin_seen = true;
        }
        self.drain_bidi_stream(stream_id)
    }

    fn on_uni_stream(
        &mut self,
        stream_id: u64,
        data: &[u8],
        fin: bool,
    ) -> Result<Vec<H3Event>, H3Error> {
        let mut events = Vec::new();
        let buf = self.uni_bufs.entry(stream_id).or_default();
        buf.extend_from_slice(data);
        let stype = if let Some(&t) = self.uni_types.get(&stream_id) {
            t
        } else {
            let mut pos = 0usize;
            let t = match decode_varint(buf, &mut pos) {
                Ok(v) => v,
                Err(QuicError::Truncated) => return Ok(events),
                Err(e) => return Err(e.into()),
            };
            buf.drain(..pos);
            match t {
                H3_STREAM_CONTROL => {
                    if self.peer_control_stream.is_some() {
                        return Err(H3Error::new(
                            H3ErrorCode::StreamCreationError,
                            "duplicate HTTP/3 control stream",
                        ));
                    }
                    self.peer_control_stream = Some(stream_id);
                }
                H3_STREAM_QPACK_ENCODER => {
                    if self.peer_qpack_enc_stream.is_some() {
                        return Err(H3Error::new(
                            H3ErrorCode::StreamCreationError,
                            "duplicate QPACK encoder stream",
                        ));
                    }
                    self.peer_qpack_enc_stream = Some(stream_id);
                }
                H3_STREAM_QPACK_DECODER => {
                    if self.peer_qpack_dec_stream.is_some() {
                        return Err(H3Error::new(
                            H3ErrorCode::StreamCreationError,
                            "duplicate QPACK decoder stream",
                        ));
                    }
                    self.peer_qpack_dec_stream = Some(stream_id);
                }
                _ => {}
            }
            self.uni_types.insert(stream_id, t);
            t
        };

        match stype {
            H3_STREAM_CONTROL => {
                if fin {
                    return Err(H3Error::new(
                        H3ErrorCode::FrameUnexpected,
                        "control stream closed",
                    ));
                }
                let raw = std::mem::take(self.uni_bufs.entry(stream_id).or_default());
                let mut offset = 0usize;
                while let Some((frame, consumed)) = H3Frame::decode_one(&raw[offset..])? {
                    offset += consumed;
                    if self.peer_settings.is_none() {
                        let H3Frame::Settings(s) = frame else {
                            return Err(H3Error::new(
                                H3ErrorCode::MissingSettings,
                                "first control stream frame must be SETTINGS",
                            ));
                        };
                        self.peer_settings = Some(s);
                        if s.qpack_max_table_capacity > 0 {
                            self.encoder = QpackEncoder::new(s.qpack_max_table_capacity);
                            let cap_inst = self.encoder.set_capacity(s.qpack_max_table_capacity)?;
                            if let Some(es) = self.local_qpack_enc_stream {
                                self.pending_out.push_back((es, cap_inst, false));
                            }
                        }
                        events.push(H3Event::Settings(s));
                        continue;
                    }
                    match frame {
                        H3Frame::Settings(_) => {
                            return Err(H3Error::new(
                                H3ErrorCode::FrameUnexpected,
                                "duplicate SETTINGS frame",
                            ));
                        }
                        H3Frame::Goaway(id) => {
                            if let Some(prev) = self.goaway_received {
                                if id > prev {
                                    return Err(H3Error::new(
                                        H3ErrorCode::IdError,
                                        "GOAWAY ID must not increase",
                                    ));
                                }
                            }
                            self.goaway_received = Some(id);
                            events.push(H3Event::Goaway(id));
                        }
                        H3Frame::CancelPush(_) | H3Frame::MaxPushId(_) | H3Frame::Unknown { .. } => {}
                        _ => {
                            return Err(H3Error::new(
                                H3ErrorCode::FrameUnexpected,
                                "frame forbidden on HTTP/3 control stream",
                            ));
                        }
                    }
                }
                self.uni_bufs.insert(stream_id, raw[offset..].to_vec());
            }
            H3_STREAM_QPACK_ENCODER => {
                let raw = std::mem::take(self.uni_bufs.entry(stream_id).or_default());
                if !raw.is_empty() {
                    let (inserted, consumed) = self
                        .decoder
                        .apply_encoder_stream_partial(&raw)
                        .map_err(|e| H3Error::new(H3ErrorCode::QpackEncoderStreamError, e.to_string()))?;
                    if consumed < raw.len() {
                        self.uni_bufs.insert(stream_id, raw[consumed..].to_vec());
                    }
                    if inserted > 0 {
                        if let Some(ds) = self.local_qpack_dec_stream {
                            let inc = crate::qpack::encode_insert_count_increment(inserted)?;
                            self.pending_out.push_back((ds, inc, false));
                        }
                    }
                    // Retry any bidirectional streams previously blocked on QPACK insert count.
                    let blocked_ids: Vec<u64> = self
                        .bidi_streams
                        .iter()
                        .filter(|(_, s)| s.blocked_header_block.is_some())
                        .map(|(&id, _)| id)
                        .collect();
                    for bid in blocked_ids {
                        events.extend(self.drain_bidi_stream(bid)?);
                    }
                }
            }
            H3_STREAM_QPACK_DECODER => {
                let raw = std::mem::take(self.uni_bufs.entry(stream_id).or_default());
                if !raw.is_empty() {
                    let _ = self
                        .encoder
                        .apply_decoder_stream(&raw)
                        .map_err(|e| H3Error::new(H3ErrorCode::QpackDecoderStreamError, e.to_string()))?;
                }
            }
            _ => {}
        }
        Ok(events)
    }

    fn drain_bidi_stream(&mut self, stream_id: u64) -> Result<Vec<H3Event>, H3Error> {
        let mut events = Vec::new();
        while let Some(st) = self.bidi_streams.get_mut(&stream_id) {
            if let Some(block) = st.blocked_header_block.clone() {
                match self.decoder.decode_field_section(&block) {
                    Ok((headers, ric)) => {
                        let Some(st) = self.bidi_streams.get_mut(&stream_id) else {
                            break;
                        };
                        st.blocked_header_block = None;
                        let end_stream = st.fin_seen && st.buf.is_empty();
                        let ev = self.accept_decoded_headers(stream_id, headers, ric, end_stream)?;
                        events.push(ev);
                    }
                    Err(QpackError::Blocked { .. }) => break,
                    Err(e) => return Err(e.into()),
                }
                continue;
            }
            let raw = std::mem::take(&mut st.buf);
            let fin_seen = st.fin_seen;
            let Some((frame, consumed)) = H3Frame::decode_one(&raw)? else {
                if let Some(st) = self.bidi_streams.get_mut(&stream_id) {
                    st.buf = raw;
                }
                break;
            };
            let rem = raw[consumed..].to_vec();
            let end_stream = fin_seen && rem.is_empty();
            if let Some(st) = self.bidi_streams.get_mut(&stream_id) {
                st.buf = rem;
            }
            match frame {
                H3Frame::Headers(block) => {
                    match self.decoder.decode_field_section(&block) {
                        Ok((headers, ric)) => {
                            let ev = self.accept_decoded_headers(stream_id, headers, ric, end_stream)?;
                            events.push(ev);
                        }
                        Err(QpackError::Blocked { .. }) => {
                            let blocked_count = self
                                .bidi_streams
                                .values()
                                .filter(|s| s.blocked_header_block.is_some())
                                .count();
                            if blocked_count >= self.decoder.max_blocked_streams() {
                                return Err(H3Error::new(
                                    H3ErrorCode::QpackDecompressionFailed,
                                    "QPACK blocked stream limit exceeded",
                                ));
                            }
                            if let Some(st) = self.bidi_streams.get_mut(&stream_id) {
                                st.blocked_header_block = Some(block);
                            }
                            break;
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                H3Frame::Data(bytes) => {
                    let Some(st) = self.bidi_streams.get(&stream_id) else {
                        break;
                    };
                    if !st.got_final_headers || st.got_trailer {
                        return Err(H3Error::new(
                            H3ErrorCode::FrameUnexpected,
                            "DATA frame outside message body",
                        ));
                    }
                    events.push(H3Event::Data {
                        stream_id,
                        data: bytes,
                        end_stream,
                    });
                }
                H3Frame::Settings(_) | H3Frame::Goaway(_) | H3Frame::CancelPush(_) | H3Frame::MaxPushId(_) => {
                    return Err(H3Error::new(
                        H3ErrorCode::FrameUnexpected,
                        "control frame forbidden on HTTP/3 request stream",
                    ));
                }
                H3Frame::PushPromise { .. } | H3Frame::Unknown { .. } => {}
            }
        }
        Ok(events)
    }

    fn accept_decoded_headers(
        &mut self,
        stream_id: u64,
        headers: Vec<(String, String)>,
        ric: u64,
        end_stream: bool,
    ) -> Result<H3Event, H3Error> {
        let field_size: usize = headers.iter().map(|(k, v)| k.len() + v.len() + 32).sum();
        if field_size > self.local_settings.max_field_section_size {
            return Err(H3Error::new(
                H3ErrorCode::MessageError,
                "field section exceeded SETTINGS_MAX_FIELD_SECTION_SIZE",
            ));
        }
        let st = self
            .bidi_streams
            .get_mut(&stream_id)
            .ok_or_else(|| H3Error::new(H3ErrorCode::InternalError, "missing request stream"))?;
        let is_trailer = st.got_final_headers;
        if is_trailer && !end_stream {
            return Err(H3Error::new(
                H3ErrorCode::MessageError,
                "HTTP/3 trailers must end stream",
            ));
        }
        validate_h2_headers(&headers, self.is_server, is_trailer)
            .map_err(|e| H3Error::new(H3ErrorCode::MessageError, e.message))?;
        let is_info = !self.is_server
            && headers
                .iter()
                .any(|(k, v)| k == ":status" && v.starts_with('1'));
        if is_info {
            if end_stream {
                return Err(H3Error::new(
                    H3ErrorCode::MessageError,
                    "informational 1xx response must not end stream",
                ));
            }
        } else if is_trailer {
            st.got_trailer = true;
        } else {
            st.got_final_headers = true;
        }
        if ric > 0 {
            if let Some(ds) = self.local_qpack_dec_stream {
                self.pending_out
                    .push_back((ds, crate::qpack::encode_section_ack(stream_id), false));
            }
        }
        Ok(H3Event::Headers {
            stream_id,
            headers,
            end_stream,
            is_trailer,
        })
    }
}
