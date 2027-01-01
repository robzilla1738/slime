//! RFC 9000 QUIC v1 variable-length integers, packet headers, frame codec, stream reassembly,
//! connection/stream flow control, RFC 9002 RTT/loss detection & retransmission, and RFC 9001
//! HKDF-SHA256 Initial secret derivation.
//!
//! Wire packets use a cleartext transport envelope so loopback UDP tests exercise real
//! packet framing, loss recovery, reordering, and flow control without claiming audited
//! TLS 1.3 1-RTT AEAD. Keep these simulation packets off public networks. Use the
//! secure_h3 module for authenticated native QUIC transport.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use crate::crypto::sha256;

/// QUIC version 1 (RFC 9000 §15).
pub const QUIC_VERSION_1: u32 = 0x0000_0001;

/// Maximum valid RFC 9000 §16 variable-length integer (`2^62 - 1`).
pub const MAX_VARINT: u64 = (1u64 << 62) - 1;

/// Maximum valid connection ID length in RFC 9000 §17.2.
pub const MAX_CID_LEN: usize = 20;

/// RFC 9001 §5.2 Initial packet salt for QUIC v1.
pub const QUIC_V1_INITIAL_SALT: [u8; 20] = [
    0x38, 0x76, 0x2c, 0xf7, 0xf5, 0x59, 0x34, 0xb3, 0x4d, 0x17, 0x9a, 0xe6, 0xa4, 0xc8, 0x0c,
    0xad, 0xcc, 0xbb, 0x7f, 0x0a,
];

/// RFC 9002 packet-threshold loss detection constant (`kPacketThreshold = 3`).
pub const PACKET_THRESHOLD: u64 = 3;

/// Default maximum UDP datagram payload size.
pub const DEFAULT_MAX_DATAGRAM: usize = 1200;

/// Errors returned by QUIC codecs and connection state transitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuicError {
    /// Input ended before completing a varint, header, or frame.
    Truncated,
    /// Varint value exceeded `2^62 - 1`.
    VarintOverflow,
    /// Connection ID length exceeded 20 bytes.
    InvalidCidLen(usize),
    /// Unsupported packet type or malformed header bits.
    InvalidPacket(&'static str),
    /// Malformed frame payload or unknown critical frame type.
    InvalidFrame(&'static str),
    /// Stream ID violated client/server or bidi/uni direction rules.
    StreamStateError(&'static str),
    /// Stream data exceeded or conflicted with the final size.
    FinalSizeError(&'static str),
    /// Peer exceeded connection or per-stream flow control limits.
    FlowControlError(&'static str),
}

impl fmt::Display for QuicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "truncated QUIC packet or frame"),
            Self::VarintOverflow => write!(f, "QUIC varint overflow"),
            Self::InvalidCidLen(n) => write!(f, "invalid QUIC CID length {n}"),
            Self::InvalidPacket(m) => write!(f, "invalid QUIC packet: {m}"),
            Self::InvalidFrame(m) => write!(f, "invalid QUIC frame: {m}"),
            Self::StreamStateError(m) => write!(f, "QUIC stream state error: {m}"),
            Self::FinalSizeError(m) => write!(f, "QUIC final size error: {m}"),
            Self::FlowControlError(m) => write!(f, "QUIC flow control error: {m}"),
        }
    }
}

impl std::error::Error for QuicError {}

/// Return encoded byte length for an RFC 9000 §16 variable-length integer.
pub fn varint_len(v: u64) -> Result<usize, QuicError> {
    if v <= 0x3f {
        Ok(1)
    } else if v <= 0x3fff {
        Ok(2)
    } else if v <= 0x3fff_ffff {
        Ok(4)
    } else if v <= MAX_VARINT {
        Ok(8)
    } else {
        Err(QuicError::VarintOverflow)
    }
}

/// Encode an RFC 9000 §16 variable-length integer in minimal form.
pub fn encode_varint(out: &mut Vec<u8>, v: u64) -> Result<(), QuicError> {
    if v <= 0x3f {
        out.push(v as u8);
    } else if v <= 0x3fff {
        out.extend_from_slice(&((v as u16) | 0x4000).to_be_bytes());
    } else if v <= 0x3fff_ffff {
        out.extend_from_slice(&((v as u32) | 0x8000_0000).to_be_bytes());
    } else if v <= MAX_VARINT {
        out.extend_from_slice(&(v | 0xc000_0000_0000_0000).to_be_bytes());
    } else {
        return Err(QuicError::VarintOverflow);
    }
    Ok(())
}

/// Decode an RFC 9000 §16 variable-length integer starting at `*pos`.
pub fn decode_varint(buf: &[u8], pos: &mut usize) -> Result<u64, QuicError> {
    let Some(&first) = buf.get(*pos) else {
        return Err(QuicError::Truncated);
    };
    let len = 1usize << (first >> 6);
    let end = pos.checked_add(len).ok_or(QuicError::Truncated)?;
    let slice = buf.get(*pos..end).ok_or(QuicError::Truncated)?;
    let mut v = u64::from(first & 0x3f);
    for &b in &slice[1..] {
        v = (v << 8) | u64::from(b);
    }
    *pos = end;
    Ok(v)
}

/// HMAC-SHA256 (RFC 2104) built on `crate::crypto::sha256`.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&sha256(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(data);
    let ih = sha256(&inner);
    let mut outer = [0u8; 96];
    outer[..64].copy_from_slice(&opad);
    outer[64..].copy_from_slice(&ih);
    sha256(&outer)
}

/// HKDF-Extract (RFC 5869 §2.2) using SHA-256.
pub fn hkdf_extract(salt: &[u8], ikm: &[u8]) -> [u8; 32] {
    hmac_sha256(salt, ikm)
}

/// TLS 1.3 / QUIC v1 `HKDF-Expand-Label` (RFC 8446 §7.1, RFC 9001 §5.1).
pub fn hkdf_expand_label(secret: &[u8; 32], label: &[u8], context: &[u8], out_len: usize) -> Vec<u8> {
    let full_label_len = 6 + label.len();
    let mut info = Vec::with_capacity(4 + full_label_len + context.len());
    info.extend_from_slice(&(out_len as u16).to_be_bytes());
    info.push(full_label_len as u8);
    info.extend_from_slice(b"tls13 ");
    info.extend_from_slice(label);
    info.push(context.len() as u8);
    info.extend_from_slice(context);
    let mut okm = Vec::with_capacity(out_len);
    let mut prev: &[u8] = &[];
    let mut prev_buf: [u8; 32];
    let mut counter = 1u8;
    while okm.len() < out_len {
        let mut msg = Vec::with_capacity(prev.len() + info.len() + 1);
        msg.extend_from_slice(prev);
        msg.extend_from_slice(&info);
        msg.push(counter);
        prev_buf = hmac_sha256(secret, &msg);
        prev = &prev_buf;
        let take = (out_len - okm.len()).min(32);
        okm.extend_from_slice(&prev_buf[..take]);
        counter = counter.wrapping_add(1);
    }
    okm
}

/// Derived RFC 9001 §5.2 Initial packet key material for one direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitialKeys {
    /// Traffic secret (32 bytes).
    pub secret: [u8; 32],
    /// `quic key` (16 bytes for AES-128-GCM).
    pub key: [u8; 16],
    /// `quic iv` (12 bytes).
    pub iv: [u8; 12],
    /// `quic hp` header protection key (16 bytes).
    pub hp: [u8; 16],
}

/// Derived client and server QUIC v1 Initial keys for `dcid`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitialSecrets {
    /// Client Initial keys.
    pub client: InitialKeys,
    /// Server Initial keys.
    pub server: InitialKeys,
}

/// Derive RFC 9001 §5.2 client and server Initial secrets/keys/IVs/HP keys for `dcid`.
pub fn derive_initial_secrets(dcid: &[u8]) -> InitialSecrets {
    let initial = hkdf_extract(&QUIC_V1_INITIAL_SALT, dcid);
    let derive_dir = |label: &[u8]| {
        let s = hkdf_expand_label(&initial, label, &[], 32);
        let mut secret = [0u8; 32];
        secret.copy_from_slice(&s);
        let mut key = [0u8; 16];
        key.copy_from_slice(&hkdf_expand_label(&secret, b"quic key", &[], 16));
        let mut iv = [0u8; 12];
        iv.copy_from_slice(&hkdf_expand_label(&secret, b"quic iv", &[], 12));
        let mut hp = [0u8; 16];
        hp.copy_from_slice(&hkdf_expand_label(&secret, b"quic hp", &[], 16));
        InitialKeys { secret, key, iv, hp }
    };
    InitialSecrets {
        client: derive_dir(b"client in"),
        server: derive_dir(b"server in"),
    }
}

/// QUIC v1 packet header variant (RFC 9000 §17).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuicHeader {
    /// Long header packet (`Initial`, `0-RTT`, `Handshake`).
    Long {
        /// Long header packet type (`0=Initial`, `1=0-RTT`, `2=Handshake`).
        packet_type: u8,
        /// QUIC version (`QUIC_VERSION_1`).
        version: u32,
        /// Destination Connection ID.
        dcid: Vec<u8>,
        /// Source Connection ID.
        scid: Vec<u8>,
        /// Initial token (empty for `0-RTT`/`Handshake`).
        token: Vec<u8>,
        /// Truncated packet number.
        pn: u32,
        /// Encoded packet number length (`1..=4`).
        pn_len: u8,
        /// Payload bytes following the packet number.
        payload_len: usize,
    },
    /// Short header (`1-RTT`) packet.
    Short {
        /// Key phase bit.
        key_phase: bool,
        /// Spin bit.
        spin: bool,
        /// Destination Connection ID (fixed length known to endpoint).
        dcid: Vec<u8>,
        /// Truncated packet number.
        pn: u32,
        /// Encoded packet number length (`1..=4`).
        pn_len: u8,
    },
    /// Version-specific Retry long header packet (`0x3`).
    Retry {
        /// QUIC version.
        version: u32,
        /// Destination Connection ID.
        dcid: Vec<u8>,
        /// Source Connection ID.
        scid: Vec<u8>,
        /// Retry token bytes.
        token: Vec<u8>,
        /// 16-byte Retry Integrity Tag.
        integrity_tag: [u8; 16],
    },
}

/// Reconstruct full packet number per RFC 9000 Appendix A.3.
pub fn decode_packet_number(largest_pn: Option<u64>, truncated_pn: u32, pn_nbits: u8) -> u64 {
    let expected = largest_pn.map_or(0, |p| p + 1);
    let pn_win = 1u64 << pn_nbits;
    let pn_hwin = pn_win / 2;
    let pn_mask = pn_win - 1;
    let candidate = (expected & !pn_mask) | u64::from(truncated_pn);
    if candidate + pn_hwin <= expected && candidate < (1u64 << 62) - pn_win {
        candidate + pn_win
    } else if candidate > expected + pn_hwin && candidate >= pn_win {
        candidate - pn_win
    } else {
        candidate
    }
}

/// Minimal encoded packet-number length (`1..=4`) given `largest_acked`.
pub fn encode_packet_number_len(pn: u64, largest_acked: Option<u64>) -> u8 {
    let unacked = largest_acked.map_or(pn + 1, |a| pn.saturating_sub(a));
    if unacked < (1u64 << 7) {
        1
    } else if unacked < (1u64 << 15) {
        2
    } else if unacked < (1u64 << 23) {
        3
    } else {
        4
    }
}

/// Encode a QUIC v1 packet header + payload into wire bytes.
pub fn encode_packet(header: &QuicHeader, payload: &[u8]) -> Result<Vec<u8>, QuicError> {
    let mut out = Vec::with_capacity(64 + payload.len());
    match header {
        QuicHeader::Long {
            packet_type,
            version,
            dcid,
            scid,
            token,
            pn,
            pn_len,
            ..
        } => {
            if *packet_type > 2 || !matches!(*pn_len, 1..=4) {
                return Err(QuicError::InvalidPacket("bad long header type or pn_len"));
            }
            if dcid.len() > MAX_CID_LEN {
                return Err(QuicError::InvalidCidLen(dcid.len()));
            }
            if scid.len() > MAX_CID_LEN {
                return Err(QuicError::InvalidCidLen(scid.len()));
            }
            out.push(0xc0 | (packet_type << 4) | (pn_len - 1));
            out.extend_from_slice(&version.to_be_bytes());
            out.push(dcid.len() as u8);
            out.extend_from_slice(dcid);
            out.push(scid.len() as u8);
            out.extend_from_slice(scid);
            if *packet_type == 0 {
                encode_varint(&mut out, token.len() as u64)?;
                out.extend_from_slice(token);
            }
            encode_varint(&mut out, (usize::from(*pn_len) + payload.len()) as u64)?;
            let pn_bytes = pn.to_be_bytes();
            out.extend_from_slice(&pn_bytes[4 - usize::from(*pn_len)..]);
            out.extend_from_slice(payload);
        }
        QuicHeader::Short {
            key_phase,
            spin,
            dcid,
            pn,
            pn_len,
        } => {
            if !matches!(*pn_len, 1..=4) {
                return Err(QuicError::InvalidPacket("bad short header pn_len"));
            }
            if dcid.len() > MAX_CID_LEN {
                return Err(QuicError::InvalidCidLen(dcid.len()));
            }
            let first = 0x40
                | if *spin { 0x20 } else { 0 }
                | if *key_phase { 0x04 } else { 0 }
                | (pn_len - 1);
            out.push(first);
            out.extend_from_slice(dcid);
            let pn_bytes = pn.to_be_bytes();
            out.extend_from_slice(&pn_bytes[4 - usize::from(*pn_len)..]);
            out.extend_from_slice(payload);
        }
        QuicHeader::Retry {
            version,
            dcid,
            scid,
            token,
            integrity_tag,
        } => {
            if dcid.len() > MAX_CID_LEN {
                return Err(QuicError::InvalidCidLen(dcid.len()));
            }
            if scid.len() > MAX_CID_LEN {
                return Err(QuicError::InvalidCidLen(scid.len()));
            }
            out.push(0xf0);
            out.extend_from_slice(&version.to_be_bytes());
            out.push(dcid.len() as u8);
            out.extend_from_slice(dcid);
            out.push(scid.len() as u8);
            out.extend_from_slice(scid);
            out.extend_from_slice(token);
            out.extend_from_slice(integrity_tag);
        }
    }
    Ok(out)
}

/// Decode a single QUIC v1 packet header and its payload slice.
pub fn decode_packet(buf: &[u8], short_dcid_len: usize) -> Result<(QuicHeader, &[u8]), QuicError> {
    let Some(&first) = buf.first() else {
        return Err(QuicError::Truncated);
    };
    if (first & 0x40) == 0 {
        return Err(QuicError::InvalidPacket("missing fixed bit"));
    }
    if (first & 0x80) != 0 {
        if buf.len() < 7 {
            return Err(QuicError::Truncated);
        }
        let packet_type = (first >> 4) & 0x03;
        let version = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]);
        let mut pos = 5usize;
        let dcid_len = usize::from(*buf.get(pos).ok_or(QuicError::Truncated)?);
        pos += 1;
        if dcid_len > MAX_CID_LEN {
            return Err(QuicError::InvalidCidLen(dcid_len));
        }
        let dcid = buf.get(pos..pos + dcid_len).ok_or(QuicError::Truncated)?.to_vec();
        pos += dcid_len;
        let scid_len = usize::from(*buf.get(pos).ok_or(QuicError::Truncated)?);
        pos += 1;
        if scid_len > MAX_CID_LEN {
            return Err(QuicError::InvalidCidLen(scid_len));
        }
        let scid = buf.get(pos..pos + scid_len).ok_or(QuicError::Truncated)?.to_vec();
        pos += scid_len;
        if packet_type == 3 {
            if buf.len() < pos + 16 {
                return Err(QuicError::Truncated);
            }
            let tag_start = buf.len() - 16;
            let token = buf[pos..tag_start].to_vec();
            let mut integrity_tag = [0u8; 16];
            integrity_tag.copy_from_slice(&buf[tag_start..]);
            return Ok((
                QuicHeader::Retry {
                    version,
                    dcid,
                    scid,
                    token,
                    integrity_tag,
                },
                &[],
            ));
        }
        let token = if packet_type == 0 {
            let tlen = decode_varint(buf, &mut pos)? as usize;
            let t_end = pos.checked_add(tlen).ok_or(QuicError::Truncated)?;
            let t = buf.get(pos..t_end).ok_or(QuicError::Truncated)?.to_vec();
            pos = t_end;
            t
        } else {
            Vec::new()
        };
        let pn_and_payload = decode_varint(buf, &mut pos)? as usize;
        let pn_len = (first & 0x03) + 1;
        if pn_and_payload < usize::from(pn_len) {
            return Err(QuicError::InvalidPacket("length shorter than packet number"));
        }
        let pkt_end = pos.checked_add(pn_and_payload).ok_or(QuicError::Truncated)?;
        if pkt_end > buf.len() {
            return Err(QuicError::Truncated);
        }
        let mut pn_bytes = [0u8; 4];
        pn_bytes[4 - usize::from(pn_len)..].copy_from_slice(&buf[pos..pos + usize::from(pn_len)]);
        let pn = u32::from_be_bytes(pn_bytes);
        pos += usize::from(pn_len);
        let payload = &buf[pos..pkt_end];
        Ok((
            QuicHeader::Long {
                packet_type,
                version,
                dcid,
                scid,
                token,
                pn,
                pn_len,
                payload_len: payload.len(),
            },
            payload,
        ))
    } else {
        if short_dcid_len > MAX_CID_LEN {
            return Err(QuicError::InvalidCidLen(short_dcid_len));
        }
        let pn_len = (first & 0x03) + 1;
        let need = 1 + short_dcid_len + usize::from(pn_len);
        if buf.len() < need {
            return Err(QuicError::Truncated);
        }
        let dcid = buf[1..1 + short_dcid_len].to_vec();
        let pn_start = 1 + short_dcid_len;
        let mut pn_bytes = [0u8; 4];
        pn_bytes[4 - usize::from(pn_len)..].copy_from_slice(&buf[pn_start..pn_start + usize::from(pn_len)]);
        let pn = u32::from_be_bytes(pn_bytes);
        Ok((
            QuicHeader::Short {
                key_phase: (first & 0x04) != 0,
                spin: (first & 0x20) != 0,
                dcid,
                pn,
                pn_len,
            },
            &buf[need..],
        ))
    }
}

/// RFC 9000 §19 ACK range `(gap, ack_range_length)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AckRange {
    /// Gap minus 2 from previous smallest acknowledged packet number.
    pub gap: u64,
    /// Additional contiguous acknowledged packets minus 1.
    pub ack_range_len: u64,
}

/// RFC 9000 §19 QUIC frame representation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuicFrame {
    /// `PADDING` (`0x00`).
    Padding,
    /// `PING` (`0x01`).
    Ping,
    /// `ACK` (`0x02`).
    Ack {
        /// Largest acknowledged packet number.
        largest_acked: u64,
        /// Encoded ACK delay.
        ack_delay: u64,
        /// First ACK range length.
        first_ack_range: u64,
        /// Additional ACK ranges.
        ranges: Vec<AckRange>,
    },
    /// `RESET_STREAM` (`0x04`).
    ResetStream {
        /// Stream ID.
        stream_id: u64,
        /// Application error code.
        error_code: u64,
        /// Final byte size.
        final_size: u64,
    },
    /// `STOP_SENDING` (`0x05`).
    StopSending {
        /// Stream ID.
        stream_id: u64,
        /// Application error code.
        error_code: u64,
    },
    /// `CRYPTO` (`0x06`).
    Crypto {
        /// Byte offset.
        offset: u64,
        /// Crypto bytes.
        data: Vec<u8>,
    },
    /// `NEW_TOKEN` (`0x07`).
    NewToken {
        /// Token bytes.
        token: Vec<u8>,
    },
    /// `STREAM` (`0x08..=0x0f`).
    Stream {
        /// Stream ID.
        stream_id: u64,
        /// Byte offset.
        offset: u64,
        /// Whether this frame marks stream FIN.
        fin: bool,
        /// Stream payload bytes.
        data: Vec<u8>,
    },
    /// `MAX_DATA` (`0x10`).
    MaxData(u64),
    /// `MAX_STREAM_DATA` (`0x11`).
    MaxStreamData {
        /// Stream ID.
        stream_id: u64,
        /// Maximum allowed bytes on the stream.
        max_data: u64,
    },
    /// `MAX_STREAMS` (`0x12` bidi / `0x13` uni).
    MaxStreams {
        /// `true` for bidirectional streams.
        bidi: bool,
        /// Maximum stream count.
        max_streams: u64,
    },
    /// `DATA_BLOCKED` (`0x14`).
    DataBlocked(u64),
    /// `STREAM_DATA_BLOCKED` (`0x15`).
    StreamDataBlocked {
        /// Stream ID.
        stream_id: u64,
        /// Limit at which blocking occurred.
        limit: u64,
    },
    /// `CONNECTION_CLOSE` (`0x1c` transport / `0x1d` application).
    ConnectionClose {
        /// `true` for application error (`0x1d`).
        is_app: bool,
        /// Error code.
        error_code: u64,
        /// Triggering frame type (`0` for unknown or app close).
        frame_type: u64,
        /// UTF-8 reason phrase.
        reason: String,
    },
    /// `HANDSHAKE_DONE` (`0x1e`).
    HandshakeDone,
}

impl QuicFrame {
    /// Returns `true` if the frame is ack-eliciting (RFC 9002 §2).
    pub fn is_ack_eliciting(&self) -> bool {
        !matches!(self, Self::Padding | Self::Ack { .. } | Self::ConnectionClose { .. })
    }

    /// Encode this frame into `out`.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), QuicError> {
        match self {
            Self::Padding => out.push(0x00),
            Self::Ping => out.push(0x01),
            Self::Ack {
                largest_acked,
                ack_delay,
                first_ack_range,
                ranges,
            } => {
                out.push(0x02);
                encode_varint(out, *largest_acked)?;
                encode_varint(out, *ack_delay)?;
                encode_varint(out, ranges.len() as u64)?;
                encode_varint(out, *first_ack_range)?;
                for r in ranges {
                    encode_varint(out, r.gap)?;
                    encode_varint(out, r.ack_range_len)?;
                }
            }
            Self::ResetStream {
                stream_id,
                error_code,
                final_size,
            } => {
                out.push(0x04);
                encode_varint(out, *stream_id)?;
                encode_varint(out, *error_code)?;
                encode_varint(out, *final_size)?;
            }
            Self::StopSending {
                stream_id,
                error_code,
            } => {
                out.push(0x05);
                encode_varint(out, *stream_id)?;
                encode_varint(out, *error_code)?;
            }
            Self::Crypto { offset, data } => {
                out.push(0x06);
                encode_varint(out, *offset)?;
                encode_varint(out, data.len() as u64)?;
                out.extend_from_slice(data);
            }
            Self::NewToken { token } => {
                if token.is_empty() {
                    return Err(QuicError::InvalidFrame("empty NEW_TOKEN"));
                }
                out.push(0x07);
                encode_varint(out, token.len() as u64)?;
                out.extend_from_slice(token);
            }
            Self::Stream {
                stream_id,
                offset,
                fin,
                data,
            } => {
                let mut ty = 0x08u8 | 0x02; // always include LEN bit for safe coalescing
                if *offset > 0 {
                    ty |= 0x04;
                }
                if *fin {
                    ty |= 0x01;
                }
                out.push(ty);
                encode_varint(out, *stream_id)?;
                if *offset > 0 {
                    encode_varint(out, *offset)?;
                }
                encode_varint(out, data.len() as u64)?;
                out.extend_from_slice(data);
            }
            Self::MaxData(v) => {
                out.push(0x10);
                encode_varint(out, *v)?;
            }
            Self::MaxStreamData {
                stream_id,
                max_data,
            } => {
                out.push(0x11);
                encode_varint(out, *stream_id)?;
                encode_varint(out, *max_data)?;
            }
            Self::MaxStreams { bidi, max_streams } => {
                out.push(if *bidi { 0x12 } else { 0x13 });
                encode_varint(out, *max_streams)?;
            }
            Self::DataBlocked(v) => {
                out.push(0x14);
                encode_varint(out, *v)?;
            }
            Self::StreamDataBlocked { stream_id, limit } => {
                out.push(0x15);
                encode_varint(out, *stream_id)?;
                encode_varint(out, *limit)?;
            }
            Self::ConnectionClose {
                is_app,
                error_code,
                frame_type,
                reason,
            } => {
                out.push(if *is_app { 0x1d } else { 0x1c });
                encode_varint(out, *error_code)?;
                if !is_app {
                    encode_varint(out, *frame_type)?;
                }
                encode_varint(out, reason.len() as u64)?;
                out.extend_from_slice(reason.as_bytes());
            }
            Self::HandshakeDone => out.push(0x1e),
        }
        Ok(())
    }

    /// Decode a sequence of QUIC frames from `payload`.
    pub fn decode_all(payload: &[u8]) -> Result<Vec<Self>, QuicError> {
        let mut pos = 0usize;
        let mut frames = Vec::new();
        while pos < payload.len() {
            let ftype = decode_varint(payload, &mut pos)?;
            let frame = match ftype {
                0x00 => Self::Padding,
                0x01 => Self::Ping,
                0x02 | 0x03 => {
                    let largest_acked = decode_varint(payload, &mut pos)?;
                    let ack_delay = decode_varint(payload, &mut pos)?;
                    let range_count = decode_varint(payload, &mut pos)? as usize;
                    let first_ack_range = decode_varint(payload, &mut pos)?;
                    if first_ack_range > largest_acked {
                        return Err(QuicError::InvalidFrame("first_ack_range > largest_acked"));
                    }
                    let mut smallest = largest_acked - first_ack_range;
                    let mut ranges = Vec::with_capacity(range_count.min(64));
                    for _ in 0..range_count {
                        let gap = decode_varint(payload, &mut pos)?;
                        let len = decode_varint(payload, &mut pos)?;
                        if smallest < gap + 2 {
                            return Err(QuicError::InvalidFrame("ACK range underflow"));
                        }
                        let largest_r = smallest - gap - 2;
                        if len > largest_r {
                            return Err(QuicError::InvalidFrame("ACK range len underflow"));
                        }
                        smallest = largest_r - len;
                        ranges.push(AckRange {
                            gap,
                            ack_range_len: len,
                        });
                    }
                    if ftype == 0x03 {
                        // Skip ECN counts (ECT0, ECT1, ECN-CE).
                        let _ = decode_varint(payload, &mut pos)?;
                        let _ = decode_varint(payload, &mut pos)?;
                        let _ = decode_varint(payload, &mut pos)?;
                    }
                    Self::Ack {
                        largest_acked,
                        ack_delay,
                        first_ack_range,
                        ranges,
                    }
                }
                0x04 => Self::ResetStream {
                    stream_id: decode_varint(payload, &mut pos)?,
                    error_code: decode_varint(payload, &mut pos)?,
                    final_size: decode_varint(payload, &mut pos)?,
                },
                0x05 => Self::StopSending {
                    stream_id: decode_varint(payload, &mut pos)?,
                    error_code: decode_varint(payload, &mut pos)?,
                },
                0x06 => {
                    let offset = decode_varint(payload, &mut pos)?;
                    let len = decode_varint(payload, &mut pos)? as usize;
                    let end = pos.checked_add(len).ok_or(QuicError::Truncated)?;
                    let data = payload.get(pos..end).ok_or(QuicError::Truncated)?.to_vec();
                    pos = end;
                    Self::Crypto { offset, data }
                }
                0x07 => {
                    let len = decode_varint(payload, &mut pos)? as usize;
                    if len == 0 {
                        return Err(QuicError::InvalidFrame("empty NEW_TOKEN"));
                    }
                    let end = pos.checked_add(len).ok_or(QuicError::Truncated)?;
                    let token = payload.get(pos..end).ok_or(QuicError::Truncated)?.to_vec();
                    pos = end;
                    Self::NewToken { token }
                }
                0x08..=0x0f => {
                    let stream_id = decode_varint(payload, &mut pos)?;
                    let offset = if (ftype & 0x04) != 0 {
                        decode_varint(payload, &mut pos)?
                    } else {
                        0
                    };
                    let len = if (ftype & 0x02) != 0 {
                        let l = decode_varint(payload, &mut pos)? as usize;
                        let end = pos.checked_add(l).ok_or(QuicError::Truncated)?;
                        if end > payload.len() {
                            return Err(QuicError::Truncated);
                        }
                        l
                    } else {
                        payload.len() - pos
                    };
                    let data = payload[pos..pos + len].to_vec();
                    pos += len;
                    offset
                        .checked_add(data.len() as u64)
                        .filter(|&end| end <= MAX_VARINT)
                        .ok_or(QuicError::FinalSizeError("stream offset overflow"))?;
                    Self::Stream {
                        stream_id,
                        offset,
                        fin: (ftype & 0x01) != 0,
                        data,
                    }
                }
                0x10 => Self::MaxData(decode_varint(payload, &mut pos)?),
                0x11 => Self::MaxStreamData {
                    stream_id: decode_varint(payload, &mut pos)?,
                    max_data: decode_varint(payload, &mut pos)?,
                },
                0x12 | 0x13 => Self::MaxStreams {
                    bidi: ftype == 0x12,
                    max_streams: decode_varint(payload, &mut pos)?,
                },
                0x14 => Self::DataBlocked(decode_varint(payload, &mut pos)?),
                0x15 => Self::StreamDataBlocked {
                    stream_id: decode_varint(payload, &mut pos)?,
                    limit: decode_varint(payload, &mut pos)?,
                },
                0x1c | 0x1d => {
                    let is_app = ftype == 0x1d;
                    let error_code = decode_varint(payload, &mut pos)?;
                    let frame_type = if is_app {
                        0
                    } else {
                        decode_varint(payload, &mut pos)?
                    };
                    let rlen = decode_varint(payload, &mut pos)? as usize;
                    let end = pos.checked_add(rlen).ok_or(QuicError::Truncated)?;
                    let rbytes = payload.get(pos..end).ok_or(QuicError::Truncated)?;
                    pos = end;
                    let reason = core::str::from_utf8(rbytes)
                        .map_err(|_| QuicError::InvalidFrame("non-UTF-8 close reason"))?
                        .to_string();
                    Self::ConnectionClose {
                        is_app,
                        error_code,
                        frame_type,
                        reason,
                    }
                }
                0x1e => Self::HandshakeDone,
                _ => return Err(QuicError::InvalidFrame("unsupported QUIC frame type")),
            };
            frames.push(frame);
        }
        Ok(frames)
    }
}

/// Out-of-order byte reassembly buffer enforcing RFC 9000 §4.5 final size rules.
#[derive(Clone, Debug, Default)]
struct RecvBuf {
    contiguous: Vec<u8>,
    read_off: u64,
    ooo: BTreeMap<u64, Vec<u8>>,
    final_size: Option<u64>,
    max_data: u64,
    advertised_max_data: u64,
    consumed: u64,
    delivered_fin: bool,
}

impl RecvBuf {
    fn new(max_data: u64) -> Self {
        Self {
            max_data,
            advertised_max_data: max_data,
            ..Self::default()
        }
    }

    fn received_max_end(&self) -> u64 {
        self.read_off + self.contiguous.len() as u64
    }

    fn highest_received_end(&self) -> u64 {
        self.ooo
            .iter()
            .map(|(o, b)| o.saturating_add(b.len() as u64))
            .max()
            .unwrap_or(0)
            .max(self.received_max_end())
    }

    fn push(&mut self, offset: u64, data: &[u8], fin: bool) -> Result<u64, QuicError> {
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or(QuicError::FinalSizeError("offset + len overflow"))?;
        if end > self.max_data {
            return Err(QuicError::FlowControlError("stream receive window exceeded"));
        }
        if let Some(fs) = self.final_size {
            if end > fs {
                return Err(QuicError::FinalSizeError("data past final size"));
            }
            if fin && end != fs {
                return Err(QuicError::FinalSizeError("conflicting final size"));
            }
        } else if fin {
            let max_seen = self
                .ooo
                .iter()
                .map(|(o, b)| *o + b.len() as u64)
                .max()
                .unwrap_or(self.received_max_end())
                .max(self.received_max_end());
            if end < max_seen {
                return Err(QuicError::FinalSizeError("final size smaller than received data"));
            }
            self.final_size = Some(end);
        }

        let cur = self.received_max_end();
        let mut newly_added = 0u64;
        if end > cur {
            let (start, slice) = if offset < cur {
                (cur, &data[(cur - offset) as usize..])
            } else {
                (offset, data)
            };
            if start == cur {
                self.contiguous.extend_from_slice(slice);
                newly_added += slice.len() as u64;
                // Drain overlapping / adjacent out-of-order chunks.
                loop {
                    let next_off = self.received_max_end();
                    let Some((&k, _)) = self.ooo.first_key_value() else {
                        break;
                    };
                    if k > next_off {
                        break;
                    }
                    let chunk = self.ooo.remove(&k).unwrap_or_default();
                    let chunk_end = k + chunk.len() as u64;
                    if chunk_end > next_off {
                        let skip = (next_off - k) as usize;
                        self.contiguous.extend_from_slice(&chunk[skip..]);
                    }
                }
            } else {
                let entry = self.ooo.entry(start).or_default();
                if slice.len() > entry.len() {
                    newly_added += (slice.len() - entry.len()) as u64;
                    *entry = slice.to_vec();
                }
            }
        }
        Ok(newly_added)
    }

    fn take_readable(&mut self) -> (Vec<u8>, bool) {
        let out = std::mem::take(&mut self.contiguous);
        self.read_off += out.len() as u64;
        self.consumed += out.len() as u64;
        let fin_now = if !self.delivered_fin && self.final_size == Some(self.read_off) {
            self.delivered_fin = true;
            true
        } else {
            false
        };
        (out, fin_now)
    }
}

#[derive(Clone, Debug)]
struct SendStream {
    data: VecDeque<u8>,
    queued_offset: u64,
    sent_offset: u64,
    fin_queued: bool,
    fin_sent: bool,
    max_stream_data: u64,
}

#[derive(Clone, Debug)]
struct SentPacket {
    sent_ms: u64,
    frames: Vec<QuicFrame>,
    ack_eliciting: bool,
}

/// Configuration for a [`QuicConnection`].
#[derive(Clone, Debug)]
pub struct QuicConfig {
    /// Initial connection-level receive flow control window.
    pub initial_max_data: u64,
    /// Initial per-stream receive flow control window.
    pub initial_max_stream_data: u64,
    /// Initial peer credit before receiving peer `MAX_DATA`.
    pub peer_initial_max_data: u64,
    /// Initial peer per-stream credit before receiving peer `MAX_STREAM_DATA`.
    pub peer_initial_max_stream_data: u64,
    /// Local Source Connection ID.
    pub local_cid: Vec<u8>,
    /// Peer Destination Connection ID.
    pub peer_cid: Vec<u8>,
}

impl QuicConfig {
    /// Construct a default configuration with explicit CIDs and 64 KiB stream / 256 KiB connection windows.
    pub fn new(local_cid: Vec<u8>, peer_cid: Vec<u8>) -> Self {
        Self {
            initial_max_data: 256 * 1024,
            initial_max_stream_data: 64 * 1024,
            peer_initial_max_data: 256 * 1024,
            peer_initial_max_stream_data: 64 * 1024,
            local_cid,
            peer_cid,
        }
    }
}

/// Event delivered by [`QuicConnection::on_datagram`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuicEvent {
    /// Ordered bytes (and optional `fin`) received on `stream_id`.
    StreamData {
        /// Stream identifier.
        stream_id: u64,
        /// Contiguous payload bytes.
        data: Vec<u8>,
        /// Stream FIN reached.
        fin: bool,
    },
    /// Stream was reset by peer.
    StreamReset {
        /// Stream identifier.
        stream_id: u64,
        /// Application error code.
        error_code: u64,
    },
    /// Connection closed by peer.
    Closed {
        /// Whether application close (`0x1d`) was used.
        is_app: bool,
        /// Error code.
        error_code: u64,
        /// Reason phrase.
        reason: String,
    },
}

/// RFC 9000 / RFC 9002 QUIC v1 transport connection state machine (no-unsafe, deterministic clock).
#[derive(Debug)]
pub struct QuicConnection {
    is_server: bool,
    cfg: QuicConfig,
    next_bidi_id: u64,
    next_uni_id: u64,
    next_pn: u64,
    largest_acked: Option<u64>,
    largest_recv_pn: Option<u64>,
    recv_pns: BTreeSet<u64>,
    ack_needed: bool,
    conn_recv_bytes: u64,
    conn_recv_max: u64,
    conn_recv_advertised: u64,
    conn_recv_consumed: u64,
    conn_send_bytes: u64,
    conn_send_max: u64,
    recv_streams: BTreeMap<u64, RecvBuf>,
    send_streams: BTreeMap<u64, SendStream>,
    control_out: VecDeque<QuicFrame>,
    sent_packets: BTreeMap<u64, SentPacket>,
    retransmit_queue: VecDeque<QuicFrame>,
    srtt_ms: Option<u64>,
    rttvar_ms: u64,
    latest_rtt_ms: u64,
    closed: bool,
    /// Total datagrams sent (telemetry).
    pub packets_sent: u64,
    /// Total frames retransmitted after loss detection (telemetry).
    pub frames_retransmitted: u64,
}

impl QuicConnection {
    /// Create a client or server QUIC v1 connection.
    pub fn new(is_server: bool, cfg: QuicConfig) -> Self {
        let (next_bidi_id, next_uni_id) = if is_server { (1, 3) } else { (0, 2) };
        let conn_recv_max = cfg.initial_max_data;
        let conn_send_max = cfg.peer_initial_max_data;
        Self {
            is_server,
            cfg,
            next_bidi_id,
            next_uni_id,
            next_pn: 0,
            largest_acked: None,
            largest_recv_pn: None,
            recv_pns: BTreeSet::new(),
            ack_needed: false,
            conn_recv_bytes: 0,
            conn_recv_max,
            conn_recv_advertised: conn_recv_max,
            conn_recv_consumed: 0,
            conn_send_bytes: 0,
            conn_send_max,
            recv_streams: BTreeMap::new(),
            send_streams: BTreeMap::new(),
            control_out: VecDeque::new(),
            sent_packets: BTreeMap::new(),
            retransmit_queue: VecDeque::new(),
            srtt_ms: None,
            rttvar_ms: 50,
            latest_rtt_ms: 0,
            closed: false,
            packets_sent: 0,
            frames_retransmitted: 0,
        }
    }

    /// Allocate the next locally-initiated bidirectional stream ID.
    pub fn open_bidi_stream(&mut self) -> u64 {
        let id = self.next_bidi_id;
        self.next_bidi_id += 4;
        self.ensure_send_stream(id);
        id
    }

    /// Allocate the next locally-initiated unidirectional stream ID.
    pub fn open_uni_stream(&mut self) -> u64 {
        let id = self.next_uni_id;
        self.next_uni_id += 4;
        self.ensure_send_stream(id);
        id
    }

    /// Queue `data` (and optional `fin`) on `stream_id`.
    pub fn send_stream(&mut self, stream_id: u64, data: &[u8], fin: bool) -> Result<(), QuicError> {
        if self.closed {
            return Err(QuicError::StreamStateError("connection closed"));
        }
        // RFC 9000 §2.1: cannot send on a peer-initiated unidirectional stream.
        let is_uni = (stream_id & 0x02) != 0;
        let peer_initiated = ((stream_id & 0x01) == 1) != self.is_server;
        if is_uni && peer_initiated {
            return Err(QuicError::StreamStateError("cannot write peer uni stream"));
        }
        let st = self.ensure_send_stream(stream_id);
        if st.fin_queued {
            return Err(QuicError::StreamStateError("stream already finished"));
        }
        st.data.extend(data);
        if fin {
            st.fin_queued = true;
        }
        Ok(())
    }

    /// Queue a graceful `CONNECTION_CLOSE` frame.
    pub fn close(&mut self, is_app: bool, error_code: u64, reason: impl Into<String>) {
        self.closed = true;
        self.control_out.push_back(QuicFrame::ConnectionClose {
            is_app,
            error_code,
            frame_type: 0,
            reason: reason.into(),
        });
    }

    /// Current smoothed RTT estimate in milliseconds (if at least one ACK was received).
    pub fn srtt_ms(&self) -> Option<u64> {
        self.srtt_ms
    }

    /// Number of unacknowledged sent packets currently in flight.
    pub fn in_flight_packets(&self) -> usize {
        self.sent_packets.len()
    }

    /// RFC 9002 PTO timeout in milliseconds (`srtt + max(4*rttvar, 1)`).
    pub fn pto_ms(&self) -> u64 {
        let srtt = self.srtt_ms.unwrap_or(100);
        srtt + (4 * self.rttvar_ms).max(1)
    }

    /// Drain pending outgoing datagrams (retransmissions, ACKs, flow-control updates, STREAM data).
    pub fn poll_transmit(&mut self, now_ms: u64) -> Result<Vec<Vec<u8>>, QuicError> {
        self.detect_time_loss(now_ms);
        let mut datagrams = Vec::new();
        let mut emitted_blocked = false;
        loop {
            let mut frames = Vec::new();
            let mut bytes = 0usize;
            let mut made_stream_progress = false;
            let budget = DEFAULT_MAX_DATAGRAM.saturating_sub(32);

            if self.ack_needed {
                if let Some(ack) = self.build_ack_frame() {
                    let mut tmp = Vec::new();
                    ack.encode(&mut tmp)?;
                    bytes += tmp.len();
                    frames.push(ack);
                    self.ack_needed = false;
                }
            }

            while let Some(f) = self.retransmit_queue.front() {
                let mut tmp = Vec::new();
                f.encode(&mut tmp)?;
                if !frames.is_empty() && bytes + tmp.len() > budget {
                    break;
                }
                bytes += tmp.len();
                if let Some(popped) = self.retransmit_queue.pop_front() {
                    frames.push(popped);
                }
            }

            while let Some(f) = self.control_out.front() {
                let mut tmp = Vec::new();
                f.encode(&mut tmp)?;
                if !frames.is_empty() && bytes + tmp.len() > budget {
                    break;
                }
                bytes += tmp.len();
                if let Some(popped) = self.control_out.pop_front() {
                    match &popped {
                        QuicFrame::MaxData(v) => {
                            if *v > self.conn_recv_max {
                                self.conn_recv_max = *v;
                            }
                        }
                        QuicFrame::MaxStreamData {
                            stream_id,
                            max_data,
                        } => {
                            if let Some(rb) = self.recv_streams.get_mut(stream_id) {
                                if *max_data > rb.max_data {
                                    rb.max_data = *max_data;
                                }
                            }
                        }
                        _ => {}
                    }
                    frames.push(popped);
                }
            }

            if !self.closed {
                let ids: Vec<u64> = self.send_streams.keys().copied().collect();
                for sid in ids {
                    if bytes + 32 >= budget {
                        break;
                    }
                    let conn_avail = self.conn_send_max.saturating_sub(self.conn_send_bytes);
                    let Some(st) = self.send_streams.get_mut(&sid) else {
                        continue;
                    };
                    if st.data.is_empty() && !(st.fin_queued && !st.fin_sent) {
                        continue;
                    }
                    let st_avail = st.max_stream_data.saturating_sub(st.sent_offset);
                    if !st.data.is_empty() && (conn_avail == 0 || st_avail == 0) {
                        if !emitted_blocked {
                            if conn_avail == 0 {
                                let f = QuicFrame::DataBlocked(self.conn_send_max);
                                frames.push(f);
                                bytes += 10;
                            } else {
                                let f = QuicFrame::StreamDataBlocked {
                                    stream_id: sid,
                                    limit: st.max_stream_data,
                                };
                                frames.push(f);
                                bytes += 12;
                            }
                            emitted_blocked = true;
                        }
                        continue;
                    }
                    let max_chunk = (budget.saturating_sub(bytes + 24))
                        .min(st.data.len())
                        .min(conn_avail as usize)
                        .min(st_avail as usize);
                    let mut chunk = Vec::with_capacity(max_chunk);
                    for _ in 0..max_chunk {
                        if let Some(b) = st.data.pop_front() {
                            chunk.push(b);
                        }
                    }
                    let fin = st.fin_queued && st.data.is_empty() && !st.fin_sent;
                    if chunk.is_empty() && !fin {
                        continue;
                    }
                    made_stream_progress = true;
                    let offset = st.sent_offset;
                    st.sent_offset += chunk.len() as u64;
                    st.queued_offset = st.sent_offset;
                    if fin {
                        st.fin_sent = true;
                    }
                    self.conn_send_bytes += chunk.len() as u64;
                    let sf = QuicFrame::Stream {
                        stream_id: sid,
                        offset,
                        fin,
                        data: chunk,
                    };
                    let mut tmp = Vec::new();
                    sf.encode(&mut tmp)?;
                    bytes += tmp.len();
                    frames.push(sf);
                }
            }

            if frames.is_empty() {
                break;
            }
            let mut payload = Vec::with_capacity(bytes);
            let mut ack_eliciting = false;
            for f in &frames {
                if f.is_ack_eliciting() {
                    ack_eliciting = true;
                }
                f.encode(&mut payload)?;
            }
            let pn = self.next_pn;
            self.next_pn += 1;
            let pn_len = encode_packet_number_len(pn, self.largest_acked);
            let header = QuicHeader::Short {
                key_phase: false,
                spin: false,
                dcid: self.cfg.peer_cid.clone(),
                pn: pn as u32,
                pn_len,
            };
            let pkt = encode_packet(&header, &payload)?;
            self.packets_sent += 1;
            if ack_eliciting {
                self.sent_packets.insert(
                    pn,
                    SentPacket {
                        sent_ms: now_ms,
                        frames,
                        ack_eliciting: true,
                    },
                );
            }
            datagrams.push(pkt);
            if !made_stream_progress && emitted_blocked && self.retransmit_queue.is_empty() && self.control_out.is_empty() {
                break;
            }
        }
        Ok(datagrams)
    }

    /// Process an incoming UDP datagram and return ordered stream/control events.
    pub fn on_datagram(&mut self, buf: &[u8], now_ms: u64) -> Result<Vec<QuicEvent>, QuicError> {
        let (hdr, payload) = decode_packet(buf, self.cfg.local_cid.len())?;
        let (trunc_pn, pn_len) = match hdr {
            QuicHeader::Short { pn, pn_len, ref dcid, .. } => {
                if dcid != &self.cfg.local_cid {
                    return Err(QuicError::InvalidPacket("DCID mismatch"));
                }
                (pn, pn_len)
            }
            QuicHeader::Long { pn, pn_len, version, ref dcid, .. } => {
                if version != QUIC_VERSION_1 {
                    return Err(QuicError::InvalidPacket("unsupported QUIC version"));
                }
                if !self.cfg.local_cid.is_empty() && dcid != &self.cfg.local_cid {
                    return Err(QuicError::InvalidPacket("DCID mismatch"));
                }
                (pn, pn_len)
            }
            QuicHeader::Retry { .. } => return Ok(Vec::new()),
        };
        let pn = decode_packet_number(self.largest_recv_pn, trunc_pn, pn_len * 8);
        if self.recv_pns.contains(&pn) {
            return Ok(Vec::new()); // duplicate datagram
        }
        self.recv_pns.insert(pn);
        self.largest_recv_pn = Some(self.largest_recv_pn.map_or(pn, |m| m.max(pn)));
        // Bound duplicate tracking window.
        if self.recv_pns.len() > 4096 {
            if let Some(&first) = self.recv_pns.first() {
                self.recv_pns.remove(&first);
            }
        }

        let frames = QuicFrame::decode_all(payload)?;
        let mut events = Vec::new();
        for f in frames {
            if f.is_ack_eliciting() {
                self.ack_needed = true;
            }
            match f {
                QuicFrame::Padding | QuicFrame::Ping | QuicFrame::HandshakeDone => {}
                QuicFrame::Ack {
                    largest_acked,
                    ack_delay: _,
                    first_ack_range,
                    ranges,
                } => {
                    self.process_ack(largest_acked, first_ack_range, &ranges, now_ms);
                }
                QuicFrame::Stream {
                    stream_id,
                    offset,
                    fin,
                    data,
                } => {
                    let rb = self
                        .recv_streams
                        .entry(stream_id)
                        .or_insert_with(|| RecvBuf::new(self.cfg.initial_max_stream_data));
                    let added = rb.push(offset, &data, fin)?;
                    self.conn_recv_bytes = self
                        .conn_recv_bytes
                        .checked_add(added)
                        .ok_or(QuicError::FlowControlError("connection receive counter overflow"))?;
                    if self.conn_recv_bytes > self.conn_recv_max {
                        return Err(QuicError::FlowControlError("connection receive window exceeded"));
                    }
                    let (bytes, fin_now) = rb.take_readable();
                    let consumed_delta = bytes.len() as u64;
                    if consumed_delta > 0 {
                        self.conn_recv_consumed += consumed_delta;
                        // Replenish stream and connection flow-control credits once half consumed.
                        // Actual receive limits grow only when the credit frame is emitted in poll_transmit.
                        let stream_target = rb.read_off + self.cfg.initial_max_stream_data;
                        if rb.consumed >= self.cfg.initial_max_stream_data / 2
                            && stream_target > rb.advertised_max_data
                        {
                            rb.advertised_max_data = stream_target;
                            rb.consumed = 0;
                            self.control_out.push_back(QuicFrame::MaxStreamData {
                                stream_id,
                                max_data: stream_target,
                            });
                        }
                        if self.conn_recv_consumed >= self.cfg.initial_max_data / 2 {
                            let conn_target = self
                                .conn_recv_advertised
                                .saturating_add(self.conn_recv_consumed);
                            self.conn_recv_advertised = conn_target;
                            self.conn_recv_consumed = 0;
                            self.control_out.push_back(QuicFrame::MaxData(conn_target));
                        }
                    }
                    if !bytes.is_empty() || fin_now {
                        events.push(QuicEvent::StreamData {
                            stream_id,
                            data: bytes,
                            fin: fin_now,
                        });
                    }
                }
                QuicFrame::MaxData(v) => {
                    if v > self.conn_send_max {
                        self.conn_send_max = v;
                    }
                }
                QuicFrame::MaxStreamData {
                    stream_id,
                    max_data,
                } => {
                    let st = self.ensure_send_stream(stream_id);
                    if max_data > st.max_stream_data {
                        st.max_stream_data = max_data;
                    }
                }
                QuicFrame::ResetStream {
                    stream_id,
                    error_code,
                    final_size,
                } => {
                    let rb = self
                        .recv_streams
                        .entry(stream_id)
                        .or_insert_with(|| RecvBuf::new(self.cfg.initial_max_stream_data));
                    if let Some(fs) = rb.final_size {
                        if fs != final_size {
                            return Err(QuicError::FinalSizeError("RESET_STREAM final_size mismatch"));
                        }
                    } else {
                        let highest = rb.highest_received_end();
                        if final_size < highest {
                            return Err(QuicError::FinalSizeError(
                                "RESET_STREAM final_size smaller than received data",
                            ));
                        }
                        if final_size > rb.max_data {
                            return Err(QuicError::FlowControlError(
                                "RESET_STREAM final_size exceeds stream receive window",
                            ));
                        }
                        let delta = final_size - highest;
                        let new_conn = self
                            .conn_recv_bytes
                            .checked_add(delta)
                            .ok_or(QuicError::FlowControlError("connection receive counter overflow"))?;
                        if new_conn > self.conn_recv_max {
                            return Err(QuicError::FlowControlError(
                                "RESET_STREAM final_size exceeds connection receive window",
                            ));
                        }
                        self.conn_recv_bytes = new_conn;
                        rb.final_size = Some(final_size);
                    }
                    events.push(QuicEvent::StreamReset {
                        stream_id,
                        error_code,
                    });
                }
                QuicFrame::ConnectionClose {
                    is_app,
                    error_code,
                    reason,
                    ..
                } => {
                    self.closed = true;
                    events.push(QuicEvent::Closed {
                        is_app,
                        error_code,
                        reason,
                    });
                }
                QuicFrame::MaxStreams { .. }
                | QuicFrame::StopSending { .. }
                | QuicFrame::Crypto { .. }
                | QuicFrame::NewToken { .. }
                | QuicFrame::DataBlocked(_)
                | QuicFrame::StreamDataBlocked { .. } => {}
            }
        }
        Ok(events)
    }

    fn ensure_send_stream(&mut self, stream_id: u64) -> &mut SendStream {
        let max_sd = self.cfg.peer_initial_max_stream_data;
        self.send_streams.entry(stream_id).or_insert(SendStream {
            data: VecDeque::new(),
            queued_offset: 0,
            sent_offset: 0,
            fin_queued: false,
            fin_sent: false,
            max_stream_data: max_sd,
        })
    }

    fn build_ack_frame(&self) -> Option<QuicFrame> {
        let &largest = self.recv_pns.last()?;
        let mut iter = self.recv_pns.iter().rev();
        let mut prev = *iter.next()?;
        let mut first_len = 0u64;
        let mut ranges = Vec::new();
        let mut in_first = true;
        for &pn in iter {
            if pn + 1 == prev {
                if in_first {
                    first_len += 1;
                } else if let Some(last) = ranges.last_mut() {
                    let r: &mut AckRange = last;
                    r.ack_range_len += 1;
                }
            } else {
                in_first = false;
                if ranges.len() >= 32 {
                    break;
                }
                ranges.push(AckRange {
                    gap: prev - pn - 2,
                    ack_range_len: 0,
                });
            }
            prev = pn;
        }
        Some(QuicFrame::Ack {
            largest_acked: largest,
            ack_delay: 0,
            first_ack_range: first_len,
            ranges,
        })
    }

    fn process_ack(&mut self, largest: u64, first_range: u64, ranges: &[AckRange], now_ms: u64) {
        let mut acked_ranges = Vec::with_capacity(1 + ranges.len());
        let first_lo = largest.saturating_sub(first_range);
        acked_ranges.push((first_lo, largest));
        let mut smallest = first_lo;
        for r in ranges {
            let hi = smallest.saturating_sub(r.gap + 2);
            let lo = hi.saturating_sub(r.ack_range_len);
            acked_ranges.push((lo, hi));
            smallest = lo;
        }
        let mut newly_acked_largest: Option<u64> = None;
        for (lo, hi) in acked_ranges {
            let hits: Vec<u64> = self
                .sent_packets
                .range(lo..=hi)
                .map(|(&pn, _)| pn)
                .collect();
            for pn in hits {
                if let Some(pkt) = self.sent_packets.remove(&pn) {
                    if pn == largest && pkt.ack_eliciting {
                        let sample = now_ms.saturating_sub(pkt.sent_ms);
                        self.update_rtt(sample);
                    }
                    newly_acked_largest = Some(newly_acked_largest.map_or(pn, |m| m.max(pn)));
                }
            }
        }
        if let Some(la) = newly_acked_largest {
            self.largest_acked = Some(self.largest_acked.map_or(la, |m| m.max(la)));
        }
        self.detect_packet_loss(now_ms);
    }

    fn update_rtt(&mut self, sample_ms: u64) {
        self.latest_rtt_ms = sample_ms;
        match self.srtt_ms {
            None => {
                self.srtt_ms = Some(sample_ms);
                self.rttvar_ms = (sample_ms / 2).max(1);
            }
            Some(srtt) => {
                let diff = srtt.abs_diff(sample_ms);
                self.rttvar_ms = (3 * self.rttvar_ms + diff) / 4;
                self.srtt_ms = Some((7 * srtt + sample_ms) / 8);
            }
        }
    }

    fn detect_packet_loss(&mut self, now_ms: u64) {
        let Some(largest_acked) = self.largest_acked else {
            return;
        };
        let loss_delay = ((9 * self.srtt_ms.unwrap_or(50).max(self.latest_rtt_ms)) / 8).max(10);
        let lost: Vec<u64> = self
            .sent_packets
            .iter()
            .filter(|(&pn, pkt)| {
                pn < largest_acked
                    && (largest_acked - pn >= PACKET_THRESHOLD
                        || now_ms.saturating_sub(pkt.sent_ms) >= loss_delay)
            })
            .map(|(&pn, _)| pn)
            .collect();
        self.requeue_lost(lost);
    }

    fn detect_time_loss(&mut self, now_ms: u64) {
        if self.sent_packets.is_empty() {
            return;
        }
        let pto = self.pto_ms().max(25);
        let lost: Vec<u64> = self
            .sent_packets
            .iter()
            .filter(|(_, pkt)| now_ms.saturating_sub(pkt.sent_ms) >= pto)
            .map(|(&pn, _)| pn)
            .collect();
        self.requeue_lost(lost);
    }

    fn requeue_lost(&mut self, lost: Vec<u64>) {
        for pn in lost {
            if let Some(pkt) = self.sent_packets.remove(&pn) {
                for f in pkt.frames {
                    if f.is_ack_eliciting() && !matches!(f, QuicFrame::Ping) {
                        self.frames_retransmitted += 1;
                        self.retransmit_queue.push_back(f);
                    }
                }
            }
        }
    }
}
