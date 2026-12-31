//! RFC 9204 QPACK header compression with the exact Appendix A 99-entry static table,
//! FIFO dynamic table with insert-count tracking, encoder/decoder stream instructions,
//! blocked-stream handling, and RFC 7541 Appendix B canonical Huffman coding.

use std::collections::VecDeque;
use std::fmt;

use crate::hpack::{decode_int, encode_int, huffman_decode, huffman_encode, HpackError};

/// Per-entry dynamic table overhead defined by RFC 9204 §3.2.1.
const ENTRY_OVERHEAD: usize = 32;

/// Exact RFC 9204 Appendix A static table (99 entries, 0-based indices 0..=98).
pub const QPACK_STATIC_TABLE: &[(&str, &str)] = &[
    (":authority", ""),
    (":path", "/"),
    ("age", "0"),
    ("content-disposition", ""),
    ("content-length", "0"),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("referer", ""),
    ("set-cookie", ""),
    (":method", "CONNECT"),
    (":method", "DELETE"),
    (":method", "GET"),
    (":method", "HEAD"),
    (":method", "OPTIONS"),
    (":method", "POST"),
    (":method", "PUT"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "103"),
    (":status", "200"),
    (":status", "304"),
    (":status", "404"),
    (":status", "503"),
    ("accept", "*/*"),
    ("accept", "application/dns-message"),
    ("accept-encoding", "gzip, deflate, br"),
    ("accept-range", "bytes"),
    ("access-control-allow-headers", "cache-control"),
    ("access-control-allow-headers", "content-type"),
    ("access-control-allow-origin", "*"),
    ("cache-control", "max-age=0"),
    ("cache-control", "max-age=2592000"),
    ("cache-control", "max-age=604800"),
    ("cache-control", "no-cache"),
    ("cache-control", "no-store"),
    ("cache-control", "public, max-age=31536000"),
    ("content-encoding", "br"),
    ("content-encoding", "gzip"),
    ("content-type", "application/dns-message"),
    ("content-type", "application/javascript"),
    ("content-type", "application/json"),
    ("content-type", "application/x-www-form-urlencoded"),
    ("content-type", "image/gif"),
    ("content-type", "image/jpeg"),
    ("content-type", "image/png"),
    ("content-type", "text/css"),
    ("content-type", "text/html; charset=utf-8"),
    ("content-type", "text/plain"),
    ("content-type", "text/plain;charset=utf-8"),
    ("range", "bytes=0-"),
    ("strict-transport-security", "max-age=31536000"),
    ("strict-transport-security", "max-age=31536000; includesubdomains"),
    ("strict-transport-security", "max-age=31536000; includesubdomains; preload"),
    ("vary", "accept-encoding"),
    ("vary", "origin"),
    ("x-content-type-options", "nosniff"),
    ("x-xss-protection", "1; mode=block"),
    (":status", "100"),
    (":status", "204"),
    (":status", "206"),
    (":status", "302"),
    (":status", "400"),
    (":status", "403"),
    (":status", "421"),
    (":status", "425"),
    (":status", "500"),
    ("accept-language", ""),
    ("access-control-allow-credentials", "FALSE"),
    ("access-control-allow-credentials", "TRUE"),
    ("access-control-allow-headers", "*"),
    ("access-control-allow-methods", "get"),
    ("access-control-allow-methods", "get, post, options"),
    ("access-control-allow-methods", "options"),
    ("access-control-expose-headers", "content-length"),
    ("access-control-request-headers", "content-type"),
    ("access-control-request-method", "get"),
    ("access-control-request-method", "post"),
    ("alt-svc", "clear"),
    ("authorization", ""),
    ("content-security-policy", "script-src 'none'; object-src 'none'; base-uri 'none'"),
    ("early-data", "1"),
    ("expect-ct", ""),
    ("forwarded", ""),
    ("if-range", ""),
    ("origin", ""),
    ("purpose", "prefetch"),
    ("server", ""),
    ("timing-allow-origin", "*"),
    ("upgrade-insecure-requests", "1"),
    ("user-agent", ""),
    ("x-forwarded-for", ""),
    ("x-frame-options", "deny"),
    ("x-frame-options", "sameorigin"),
];

/// Errors returned by QPACK encoding/decoding and stream instruction processing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QpackError {
    /// Input ended before completing an instruction, prefix, or field line.
    Truncated,
    /// Prefix integer overflowed `usize`.
    IntegerOverflow,
    /// Static or dynamic table index is out of range or evicted.
    InvalidIndex(usize),
    /// Huffman decoding failed (EOS or invalid padding).
    Huffman(&'static str),
    /// Decoded header name or value is not valid UTF-8.
    InvalidUtf8,
    /// Dynamic table capacity exceeded peer limit.
    CapacityExceeded {
        /// Requested capacity in bytes.
        requested: usize,
        /// Configured maximum capacity in bytes.
        limit: usize,
    },
    /// Required Insert Count exceeds current decoder Insert Count (wait for encoder stream).
    Blocked {
        /// Required Insert Count declared in the field section prefix.
        required: u64,
        /// Current Insert Count applied on the decoder.
        have: u64,
    },
    /// Field section referenced an entry beyond Required Insert Count or invalid Base.
    DecompressionFailed(&'static str),
    /// Decoder stream sent an invalid increment (`0` or beyond total inserted).
    DecoderStreamError(&'static str),
}

impl From<HpackError> for QpackError {
    fn from(err: HpackError) -> Self {
        match err {
            HpackError::Truncated => Self::Truncated,
            HpackError::IntegerOverflow => Self::IntegerOverflow,
            HpackError::InvalidIndex(i) => Self::InvalidIndex(i),
            HpackError::Huffman(m) => Self::Huffman(m),
            HpackError::InvalidUtf8 => Self::InvalidUtf8,
            HpackError::TableSizeExceeded { requested, limit } => {
                Self::CapacityExceeded { requested, limit }
            }
            HpackError::DynamicTableSizeUpdateOrder => {
                Self::DecompressionFailed("unexpected table size update")
            }
        }
    }
}

impl fmt::Display for QpackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => write!(f, "truncated QPACK data"),
            Self::IntegerOverflow => write!(f, "QPACK integer overflow"),
            Self::InvalidIndex(i) => write!(f, "invalid QPACK table index {i}"),
            Self::Huffman(m) => write!(f, "QPACK Huffman error: {m}"),
            Self::InvalidUtf8 => write!(f, "QPACK string is not valid UTF-8"),
            Self::CapacityExceeded { requested, limit } => {
                write!(f, "QPACK capacity {requested} exceeds limit {limit}")
            }
            Self::Blocked { required, have } => {
                write!(f, "QPACK section blocked: need insert count {required}, have {have}")
            }
            Self::DecompressionFailed(m) => write!(f, "QPACK decompression failed: {m}"),
            Self::DecoderStreamError(m) => write!(f, "QPACK decoder stream error: {m}"),
        }
    }
}

impl std::error::Error for QpackError {}

/// Decoded QPACK decoder-stream instruction (RFC 9204 §4.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecoderInstruction {
    /// Section Acknowledgment (stream ID).
    SectionAck(u64),
    /// Stream Cancellation (stream ID).
    StreamCancel(u64),
    /// Insert Count Increment (must be > 0).
    InsertCountIncrement(u64),
}

/// Output of [`QpackEncoder::encode_field_section`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedFieldSection {
    /// Bytes to append to the QPACK encoder unidirectional stream (type `0x02`).
    pub encoder_stream: Vec<u8>,
    /// Encoded header block payload for an HTTP/3 `HEADERS` frame.
    pub header_block: Vec<u8>,
    /// Required Insert Count (`0` when only static entries or literals were used).
    pub required_insert_count: u64,
}

#[derive(Clone, Debug)]
struct DynEntry {
    abs_index: u64,
    name: String,
    value: String,
}

#[derive(Clone, Debug)]
struct QpackDynamicTable {
    entries: VecDeque<DynEntry>,
    size: usize,
    capacity: usize,
    max_capacity: usize,
    insert_count: u64,
}

impl QpackDynamicTable {
    fn new(max_capacity: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            size: 0,
            capacity: 0,
            max_capacity,
            insert_count: 0,
        }
    }

    fn entry_size(name: &str, value: &str) -> usize {
        ENTRY_OVERHEAD.saturating_add(name.len()).saturating_add(value.len())
    }

    fn set_capacity(&mut self, cap: usize) -> Result<(), QpackError> {
        if cap > self.max_capacity {
            return Err(QpackError::CapacityExceeded {
                requested: cap,
                limit: self.max_capacity,
            });
        }
        self.capacity = cap;
        self.evict_to_fit();
        Ok(())
    }

    fn evict_to_fit(&mut self) {
        while self.size > self.capacity {
            if let Some(old) = self.entries.pop_back() {
                self.size -= Self::entry_size(&old.name, &old.value);
            } else {
                break;
            }
        }
    }

    fn insert(&mut self, name: String, value: String) -> Option<u64> {
        let esz = Self::entry_size(&name, &value);
        if esz > self.capacity {
            // Per RFC 9204 §3.2.2, an oversized insert empties the table and still advances nothing.
            self.entries.clear();
            self.size = 0;
            return None;
        }
        while self.size + esz > self.capacity {
            if let Some(old) = self.entries.pop_back() {
                self.size -= Self::entry_size(&old.name, &old.value);
            } else {
                break;
            }
        }
        let abs = self.insert_count;
        self.insert_count += 1;
        self.entries.push_front(DynEntry {
            abs_index: abs,
            name,
            value,
        });
        self.size += esz;
        Some(abs)
    }

    fn get_abs(&self, abs: u64) -> Option<(&str, &str)> {
        self.entries
            .iter()
            .find(|e| e.abs_index == abs)
            .map(|e| (e.name.as_str(), e.value.as_str()))
    }

    fn get_relative_enc(&self, rel: usize) -> Option<(&str, &str)> {
        self.entries.get(rel).map(|e| (e.name.as_str(), e.value.as_str()))
    }

    fn find_exact(&self, name: &str, value: &str) -> Option<u64> {
        self.entries
            .iter()
            .find(|e| e.name == name && e.value == value)
            .map(|e| e.abs_index)
    }

    fn find_name(&self, name: &str) -> Option<u64> {
        self.entries
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.abs_index)
    }
}

fn static_find(name: &str, value: &str) -> (Option<usize>, Option<usize>) {
    let mut name_hit = None;
    for (i, &(n, v)) in QPACK_STATIC_TABLE.iter().enumerate() {
        if n == name {
            if v == value {
                return (Some(i), Some(i));
            }
            if name_hit.is_none() {
                name_hit = Some(i);
            }
        }
    }
    (None, name_hit)
}

fn encode_string(out: &mut Vec<u8>, prefix_bits: u8, h_bit: u8, base_mask: u8, s: &str, huffman: bool) {
    let raw = s.as_bytes();
    if huffman {
        let enc = huffman_encode(raw);
        if enc.len() < raw.len() {
            encode_int(out, prefix_bits, base_mask | h_bit, enc.len());
            out.extend_from_slice(&enc);
            return;
        }
    }
    encode_int(out, prefix_bits, base_mask, raw.len());
    out.extend_from_slice(raw);
}

fn decode_string(buf: &[u8], pos: &mut usize, prefix_bits: u8, h_bit: u8) -> Result<String, QpackError> {
    let Some(&first) = buf.get(*pos) else {
        return Err(QpackError::Truncated);
    };
    let is_huff = (first & h_bit) != 0;
    let len = decode_int(buf, pos, prefix_bits)?;
    let end = pos.checked_add(len).ok_or(QpackError::IntegerOverflow)?;
    let slice = buf.get(*pos..end).ok_or(QpackError::Truncated)?;
    *pos = end;
    let bytes = if is_huff {
        huffman_decode(slice)?
    } else {
        slice.to_vec()
    };
    String::from_utf8(bytes).map_err(|_| QpackError::InvalidUtf8)
}

fn encode_required_insert_count(ric: u64, max_table_capacity: usize) -> u64 {
    if ric == 0 {
        return 0;
    }
    let max_entries = (max_table_capacity / ENTRY_OVERHEAD) as u64;
    if max_entries == 0 {
        return 0;
    }
    (ric % (2 * max_entries)) + 1
}

fn decode_required_insert_count(
    encoded: u64,
    total_inserts: u64,
    max_table_capacity: usize,
) -> Result<u64, QpackError> {
    if encoded == 0 {
        return Ok(0);
    }
    let max_entries = (max_table_capacity / ENTRY_OVERHEAD) as u64;
    if max_entries == 0 {
        return Err(QpackError::DecompressionFailed(
            "non-zero required insert count with zero table capacity",
        ));
    }
    let full_range = 2 * max_entries;
    if encoded > full_range {
        return Err(QpackError::DecompressionFailed("encoded required insert count out of range"));
    }
    let max_value = total_inserts + max_entries;
    let max_wrapped = (max_value / full_range) * full_range;
    let mut ric = max_wrapped + encoded - 1;
    if ric > max_value {
        if ric <= full_range {
            return Err(QpackError::DecompressionFailed("required insert count underflow"));
        }
        ric -= full_range;
    }
    if ric == 0 {
        return Err(QpackError::DecompressionFailed("wrapped required insert count resolved to zero"));
    }
    Ok(ric)
}

/// RFC 9204 QPACK encoder.
#[derive(Clone, Debug)]
pub struct QpackEncoder {
    table: QpackDynamicTable,
    huffman: bool,
    known_received_count: u64,
}

impl QpackEncoder {
    /// Create a QPACK encoder with the given peer dynamic table limit (`0` for static-only).
    pub fn new(max_table_capacity: usize) -> Self {
        Self {
            table: QpackDynamicTable::new(max_table_capacity),
            huffman: true,
            known_received_count: 0,
        }
    }

    /// Enable or disable Huffman coding for emitted string literals.
    pub fn set_huffman(&mut self, enabled: bool) {
        self.huffman = enabled;
    }

    /// Apply a dynamic table capacity update and return encoder-stream instruction bytes.
    pub fn set_capacity(&mut self, capacity: usize) -> Result<Vec<u8>, QpackError> {
        self.table.set_capacity(capacity)?;
        let mut out = Vec::new();
        encode_int(&mut out, 5, 0x20, capacity);
        Ok(out)
    }

    /// Encode a Duplicate instruction referencing relative encoder index `rel_index`.
    pub fn encode_duplicate(&mut self, rel_index: usize) -> Result<Vec<u8>, QpackError> {
        let Some((n, v)) = self.table.get_relative_enc(rel_index) else {
            return Err(QpackError::InvalidIndex(rel_index));
        };
        let (n, v) = (n.to_string(), v.to_string());
        let _ = self.table.insert(n, v);
        let mut out = Vec::new();
        encode_int(&mut out, 5, 0x00, rel_index);
        Ok(out)
    }

    /// Current encoder Insert Count.
    pub fn insert_count(&self) -> u64 {
        self.table.insert_count
    }

    /// Known Received Count acknowledged by the peer decoder.
    pub fn known_received_count(&self) -> u64 {
        self.known_received_count
    }

    /// Process decoder-stream instructions (Section Ack, Stream Cancel, Insert Count Increment).
    pub fn apply_decoder_stream(&mut self, mut buf: &[u8]) -> Result<Vec<DecoderInstruction>, QpackError> {
        let mut pos = 0usize;
        let mut insts = Vec::new();
        while pos < buf.len() {
            let b = buf[pos];
            if (b & 0x80) != 0 {
                let sid = decode_int(buf, &mut pos, 7)? as u64;
                insts.push(DecoderInstruction::SectionAck(sid));
            } else if (b & 0x40) != 0 {
                let sid = decode_int(buf, &mut pos, 6)? as u64;
                insts.push(DecoderInstruction::StreamCancel(sid));
            } else {
                let inc = decode_int(buf, &mut pos, 6)? as u64;
                if inc == 0 {
                    return Err(QpackError::DecoderStreamError("zero insert count increment"));
                }
                let next = self
                    .known_received_count
                    .checked_add(inc)
                    .ok_or(QpackError::IntegerOverflow)?;
                if next > self.table.insert_count {
                    return Err(QpackError::DecoderStreamError(
                        "insert count increment exceeds emitted inserts",
                    ));
                }
                self.known_received_count = next;
                insts.push(DecoderInstruction::InsertCountIncrement(inc));
            }
        }
        let _ = &mut buf;
        Ok(insts)
    }

    /// Encode a field section, optionally inserting cacheable entries into the dynamic table.
    pub fn encode_field_section(&mut self, headers: &[(String, String)]) -> EncodedFieldSection {
        let mut enc_stream = Vec::new();
        let mut body = Vec::new();
        let base = self.table.insert_count;
        let mut max_abs_used: Option<u64> = None;

        for (name, value) in headers {
            let (s_exact, s_name) = static_find(name, value);
            if let Some(sidx) = s_exact {
                // Indexed Field Line (static, T=1): 11xxxxxx
                encode_int(&mut body, 6, 0xc0, sidx);
                continue;
            }
            if let Some(abs) = self.table.find_exact(name, value) {
                emit_dyn_indexed(&mut body, base, abs);
                max_abs_used = Some(max_abs_used.map_or(abs, |m| m.max(abs)));
                continue;
            }
            // Insert non-sensitive entries when capacity allows.
            let sensitive = name == "authorization" || name == "cookie" || name == "set-cookie";
            if !sensitive && self.table.capacity >= QpackDynamicTable::entry_size(name, value) {
                if let Some(abs) = self.table.insert(name.clone(), value.clone()) {
                    if let Some(sidx) = s_name {
                        // Insert With Name Reference (static, T=1): 11xxxxxx
                        encode_int(&mut enc_stream, 6, 0xc0, sidx);
                    } else if let Some(d_abs) = self
                        .table
                        .entries
                        .iter()
                        .find(|e| e.abs_index < abs && e.name == *name)
                        .map(|e| e.abs_index)
                    {
                        // Insert With Name Reference (dynamic, T=0): 10xxxxxx
                        let rel = (abs - 1 - d_abs) as usize;
                        encode_int(&mut enc_stream, 6, 0x80, rel);
                    } else {
                        // Insert With Literal Name: 01Hxxxxx
                        encode_string(&mut enc_stream, 5, 0x20, 0x40, name, self.huffman);
                    }
                    encode_string(&mut enc_stream, 7, 0x80, 0x00, value, self.huffman);
                    emit_dyn_indexed(&mut body, base, abs);
                    max_abs_used = Some(max_abs_used.map_or(abs, |m| m.max(abs)));
                    continue;
                }
            }
            if let Some(sidx) = s_name {
                // Literal Field Line With Name Reference (static, T=1): 01NTxxxx
                let n_bit = if sensitive { 0x20 } else { 0x00 };
                encode_int(&mut body, 4, 0x50 | n_bit, sidx);
                encode_string(&mut body, 7, 0x80, 0x00, value, self.huffman);
            } else if let Some(d_abs) = self.table.find_name(name) {
                let n_bit = if sensitive { 0x20 } else { 0x00 };
                if d_abs < base {
                    // Literal With Name Reference (dynamic, T=0): 01NTxxxx
                    let rel = (base - 1 - d_abs) as usize;
                    encode_int(&mut body, 4, 0x40 | n_bit, rel);
                } else {
                    // Literal With Post-Base Name Reference: 0000Nxxx
                    let n_pb = if sensitive { 0x08 } else { 0x00 };
                    let pb = (d_abs - base) as usize;
                    encode_int(&mut body, 3, n_pb, pb);
                }
                encode_string(&mut body, 7, 0x80, 0x00, value, self.huffman);
            } else {
                // Literal Field Line With Literal Name: 001NHxxx
                let n_bit = if sensitive { 0x10 } else { 0x00 };
                encode_string(&mut body, 3, 0x08, 0x20 | n_bit, name, self.huffman);
                encode_string(&mut body, 7, 0x80, 0x00, value, self.huffman);
            }
        }

        let ric = max_abs_used.map_or(0, |a| a + 1);
        let mut header_block = Vec::with_capacity(body.len() + 4);
        let enc_ric = encode_required_insert_count(ric, self.table.max_capacity);
        encode_int(&mut header_block, 8, 0x00, enc_ric as usize);
        if ric == 0 {
            header_block.push(0x00);
        } else if base >= ric {
            encode_int(&mut header_block, 7, 0x00, (base - ric) as usize);
        } else {
            encode_int(&mut header_block, 7, 0x80, (ric - base - 1) as usize);
        }
        header_block.extend_from_slice(&body);
        EncodedFieldSection {
            encoder_stream: enc_stream,
            header_block,
            required_insert_count: ric,
        }
    }
}

fn emit_dyn_indexed(body: &mut Vec<u8>, base: u64, abs: u64) {
    if abs < base {
        // Indexed Field Line (dynamic, T=0): 10xxxxxx
        encode_int(body, 6, 0x80, (base - 1 - abs) as usize);
    } else {
        // Indexed Field Line With Post-Base Index: 0001xxxx
        encode_int(body, 4, 0x10, (abs - base) as usize);
    }
}

/// Encode a QPACK decoder-stream Section Acknowledgment for `stream_id`.
pub fn encode_section_ack(stream_id: u64) -> Vec<u8> {
    let mut out = Vec::new();
    encode_int(&mut out, 7, 0x80, stream_id as usize);
    out
}

/// Encode a QPACK decoder-stream Stream Cancellation for `stream_id`.
pub fn encode_stream_cancel(stream_id: u64) -> Vec<u8> {
    let mut out = Vec::new();
    encode_int(&mut out, 6, 0x40, stream_id as usize);
    out
}

/// Encode a QPACK decoder-stream Insert Count Increment instruction.
pub fn encode_insert_count_increment(increment: u64) -> Result<Vec<u8>, QpackError> {
    if increment == 0 {
        return Err(QpackError::DecoderStreamError("zero insert count increment"));
    }
    let mut out = Vec::new();
    encode_int(&mut out, 6, 0x00, increment as usize);
    Ok(out)
}

/// RFC 9204 QPACK decoder.
#[derive(Clone, Debug)]
pub struct QpackDecoder {
    table: QpackDynamicTable,
    max_blocked_streams: usize,
}

impl QpackDecoder {
    /// Create a QPACK decoder enforcing `max_table_capacity` and `max_blocked_streams`.
    pub fn new(max_table_capacity: usize, max_blocked_streams: usize) -> Self {
        Self {
            table: QpackDynamicTable::new(max_table_capacity),
            max_blocked_streams,
        }
    }

    /// Maximum dynamic table capacity advertised in HTTP/3 `SETTINGS`.
    pub fn max_table_capacity(&self) -> usize {
        self.table.max_capacity
    }

    /// Maximum blocked streams advertised in HTTP/3 `SETTINGS`.
    pub fn max_blocked_streams(&self) -> usize {
        self.max_blocked_streams
    }

    /// Total dynamic table entries inserted so far.
    pub fn insert_count(&self) -> u64 {
        self.table.insert_count
    }

    /// Apply complete instructions from the peer's QPACK encoder stream.
    /// Returns the number of newly inserted dynamic entries (for `Insert Count Increment`).
    pub fn apply_encoder_stream(&mut self, buf: &[u8]) -> Result<u64, QpackError> {
        let (inserted, consumed) = self.apply_encoder_stream_partial(buf)?;
        if consumed != buf.len() {
            return Err(QpackError::Truncated);
        }
        Ok(inserted)
    }

    /// Apply all complete instructions in `buf`, stopping cleanly before a trailing
    /// truncated instruction. Returns `(inserted_count, bytes_consumed)`.
    pub fn apply_encoder_stream_partial(&mut self, buf: &[u8]) -> Result<(u64, usize), QpackError> {
        let mut pos = 0usize;
        let before = self.table.insert_count;
        while pos < buf.len() {
            let saved = pos;
            let b = buf[pos];
            let res: Result<(), QpackError> = (|| {
                if (b & 0x80) != 0 {
                    // Insert With Name Reference: 1Txxxxxx
                    let is_static = (b & 0x40) != 0;
                    let idx = decode_int(buf, &mut pos, 6)?;
                    let name = if is_static {
                        QPACK_STATIC_TABLE
                            .get(idx)
                            .ok_or(QpackError::InvalidIndex(idx))?
                            .0
                            .to_string()
                    } else {
                        self.table
                            .get_relative_enc(idx)
                            .ok_or(QpackError::InvalidIndex(idx))?
                            .0
                            .to_string()
                    };
                    let value = decode_string(buf, &mut pos, 7, 0x80)?;
                    let _ = self.table.insert(name, value);
                } else if (b & 0x40) != 0 {
                    // Insert With Literal Name: 01Hxxxxx
                    let name = decode_string(buf, &mut pos, 5, 0x20)?;
                    let value = decode_string(buf, &mut pos, 7, 0x80)?;
                    let _ = self.table.insert(name, value);
                } else if (b & 0x20) != 0 {
                    // Set Dynamic Table Capacity: 001xxxxx
                    let cap = decode_int(buf, &mut pos, 5)?;
                    self.table.set_capacity(cap)?;
                } else {
                    // Duplicate: 000xxxxx
                    let idx = decode_int(buf, &mut pos, 5)?;
                    let (n, v) = self
                        .table
                        .get_relative_enc(idx)
                        .ok_or(QpackError::InvalidIndex(idx))?;
                    let (n, v) = (n.to_string(), v.to_string());
                    let _ = self.table.insert(n, v);
                }
                Ok(())
            })();
            match res {
                Ok(()) => {}
                Err(QpackError::Truncated) => {
                    pos = saved;
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok((self.table.insert_count - before, pos))
    }

    /// Decode an HTTP/3 `HEADERS` field section. Returns `(headers, required_insert_count)`.
    pub fn decode_field_section(
        &self,
        buf: &[u8],
    ) -> Result<(Vec<(String, String)>, u64), QpackError> {
        let mut pos = 0usize;
        let enc_ric = decode_int(buf, &mut pos, 8)? as u64;
        let Some(&sign_byte) = buf.get(pos) else {
            return Err(QpackError::Truncated);
        };
        let sign = (sign_byte & 0x80) != 0;
        let delta_base = decode_int(buf, &mut pos, 7)? as u64;
        let ric = decode_required_insert_count(enc_ric, self.table.insert_count, self.table.max_capacity)?;
        if ric > self.table.insert_count {
            return Err(QpackError::Blocked {
                required: ric,
                have: self.table.insert_count,
            });
        }
        let base = if !sign {
            ric.checked_add(delta_base)
                .ok_or(QpackError::DecompressionFailed("base overflow"))?
        } else {
            if ric <= delta_base {
                return Err(QpackError::DecompressionFailed("negative base"));
            }
            ric - delta_base - 1
        };

        let mut headers = Vec::new();
        let mut used_dynamic = false;
        while pos < buf.len() {
            let b = buf[pos];
            if (b & 0x80) != 0 {
                // Indexed Field Line: 1Txxxxxx
                let is_static = (b & 0x40) != 0;
                let idx = decode_int(buf, &mut pos, 6)?;
                let (n, v) = if is_static {
                    QPACK_STATIC_TABLE
                        .get(idx)
                        .copied()
                        .ok_or(QpackError::InvalidIndex(idx))?
                } else {
                    used_dynamic = true;
                    let abs = base
                        .checked_sub(1 + idx as u64)
                        .ok_or(QpackError::InvalidIndex(idx))?;
                    self.table.get_abs(abs).ok_or(QpackError::InvalidIndex(idx))?
                };
                headers.push((n.to_string(), v.to_string()));
            } else if (b & 0x40) != 0 {
                // Literal Field Line With Name Reference: 01NTxxxx
                let is_static = (b & 0x10) != 0;
                let idx = decode_int(buf, &mut pos, 4)?;
                let name = if is_static {
                    QPACK_STATIC_TABLE
                        .get(idx)
                        .ok_or(QpackError::InvalidIndex(idx))?
                        .0
                } else {
                    used_dynamic = true;
                    let abs = base
                        .checked_sub(1 + idx as u64)
                        .ok_or(QpackError::InvalidIndex(idx))?;
                    self.table.get_abs(abs).ok_or(QpackError::InvalidIndex(idx))?.0
                }
                .to_string();
                let value = decode_string(buf, &mut pos, 7, 0x80)?;
                headers.push((name, value));
            } else if (b & 0x20) != 0 {
                // Literal Field Line With Literal Name: 001NHxxx
                let name = decode_string(buf, &mut pos, 3, 0x08)?;
                let value = decode_string(buf, &mut pos, 7, 0x80)?;
                headers.push((name, value));
            } else if (b & 0x10) != 0 {
                // Indexed Field Line With Post-Base Index: 0001xxxx
                used_dynamic = true;
                let pb = decode_int(buf, &mut pos, 4)? as u64;
                let abs = base
                    .checked_add(pb)
                    .ok_or(QpackError::InvalidIndex(pb as usize))?;
                let (n, v) = self
                    .table
                    .get_abs(abs)
                    .ok_or(QpackError::InvalidIndex(pb as usize))?;
                headers.push((n.to_string(), v.to_string()));
            } else {
                // Literal Field Line With Post-Base Name Reference: 0000Nxxx
                used_dynamic = true;
                let pb = decode_int(buf, &mut pos, 3)? as u64;
                let abs = base
                    .checked_add(pb)
                    .ok_or(QpackError::InvalidIndex(pb as usize))?;
                let name = self
                    .table
                    .get_abs(abs)
                    .ok_or(QpackError::InvalidIndex(pb as usize))?
                    .0
                    .to_string();
                let value = decode_string(buf, &mut pos, 7, 0x80)?;
                headers.push((name, value));
            }
        }
        if ric == 0 && used_dynamic {
            return Err(QpackError::DecompressionFailed(
                "dynamic reference with zero required insert count",
            ));
        }
        Ok((headers, ric))
    }
}
