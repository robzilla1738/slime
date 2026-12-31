//! Crash-safe checksummed circular ring (`SLMRNG01`) with alternating A/B headers,
//! compact varint IDs, delta timestamps, self-contained batch dictionaries, and
//! content-based `SLMCMP01` compression. Pure safe Rust (`#![forbid(unsafe_code)]`).

use std::collections::{HashMap, VecDeque};

use crate::mini_json::Json;
use crate::request_run::{
    compress_bytes, decompress_bytes, fnv1a64, RequestArchive, RequestEvent, RequestHeader,
    SpanRef, UncoveredRange, MAX_SLMRUN02_BYTES,
};
use crate::slimerun::{LogicalHandle, RunEventKind};

pub const SLMRNG01_MAGIC: &[u8; 8] = b"SLMRNG01";
pub const SLMRNG01_VERSION: u16 = 1;
pub const RING_HEADER_SLOT_BYTES: usize = 128;
pub const RING_DATA_OFFSET: usize = RING_HEADER_SLOT_BYTES * 2;
pub const RING_RECORD_HEADER_BYTES: usize = 16;

pub const RING_FLAG_WRAPPED: u16 = 1;
pub const RING_FLAG_COMPLETE: u16 = 2;
pub const RING_FLAG_CRASH_DUMP: u16 = 4;

const REC_TAG_BATCH: u8 = 1;
const REC_TAG_JSON_EVENT: u8 = 2;
const REC_TAG_JSON_BATCH: u8 = 3;
const REC_TAG_META: u8 = 4;
const REC_FLAG_LZ: u8 = 1;
const WRAP_MARKER: u32 = u32::MAX;
const ENTRY_DICT: u8 = 1;
const ENTRY_SCHEMA: u8 = 2;
const ENTRY_EVENT: u8 = 3;

const EVF_SEQ_STEP_1: u8 = 1;
const EVF_HAS_NS: u8 = 2;
const EVF_HAS_HANDLE: u8 = 4;
const EVF_NONZERO_TASK: u8 = 8;
const EVF_SAME_REQ: u8 = 16;
const EVF_SAME_SPAN: u8 = 32;
const EVF_HAS_CALLERS: u8 = 64;

const JV_NULL: u8 = 0;
const JV_FALSE: u8 = 1;
const JV_TRUE: u8 = 2;
const JV_ZERO_U: u8 = 3;
const JV_ZERO_I: u8 = 4;
const JV_UINT_DELTA: u8 = 5;
const JV_INT_DELTA: u8 = 6;
const JV_F64: u8 = 7;
const JV_STR: u8 = 8;
const JV_ARR: u8 = 9;
const JV_OBJ: u8 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingHeader {
    pub version: u16,
    pub flags: u16,
    pub generation: u64,
    pub capacity: u64,
    pub write_pos: u64,
    pub read_pos: u64,
    pub first_seq: u64,
    pub last_seq: u64,
    pub dropped_events: u64,
    pub dropped_bytes: u64,
    pub base_ns: u64,
    pub uncovered_head_last_seq: u64,
    pub uncovered_head_first_seq: u64,
    /// Optional target triple populated from a `REC_TAG_META` record inside the ring.
    pub target_triple: String,
}

impl RingHeader {
    fn encode(&self) -> [u8; RING_HEADER_SLOT_BYTES] {
        let mut buf = [0u8; RING_HEADER_SLOT_BYTES];
        buf[0..8].copy_from_slice(SLMRNG01_MAGIC);
        buf[8..10].copy_from_slice(&self.version.to_le_bytes());
        buf[10..12].copy_from_slice(&self.flags.to_le_bytes());
        buf[16..24].copy_from_slice(&self.generation.to_le_bytes());
        buf[24..32].copy_from_slice(&self.capacity.to_le_bytes());
        buf[32..40].copy_from_slice(&self.write_pos.to_le_bytes());
        buf[40..48].copy_from_slice(&self.first_seq.to_le_bytes());
        buf[48..56].copy_from_slice(&self.last_seq.to_le_bytes());
        buf[56..64].copy_from_slice(&self.dropped_events.to_le_bytes());
        buf[64..72].copy_from_slice(&self.dropped_bytes.to_le_bytes());
        buf[72..80].copy_from_slice(&self.base_ns.to_le_bytes());
        buf[80..88].copy_from_slice(&self.uncovered_head_last_seq.to_le_bytes());
        buf[88..96].copy_from_slice(&self.read_pos.to_le_bytes());
        buf[96..104].copy_from_slice(&self.uncovered_head_first_seq.to_le_bytes());
        let csum = fnv1a64(&buf[0..120]);
        buf[120..128].copy_from_slice(&csum.to_le_bytes());
        buf
    }

    fn decode(slot: &[u8], file_len: usize) -> Option<Self> {
        if slot.len() < RING_HEADER_SLOT_BYTES || &slot[0..8] != SLMRNG01_MAGIC {
            return None;
        }
        let want = u64::from_le_bytes(slot[120..128].try_into().ok()?);
        if fnv1a64(&slot[0..120]) != want {
            return None;
        }
        let version = u16::from_le_bytes(slot[8..10].try_into().ok()?);
        if version != SLMRNG01_VERSION {
            return None;
        }
        let flags = u16::from_le_bytes(slot[10..12].try_into().ok()?);
        let generation = u64::from_le_bytes(slot[16..24].try_into().ok()?);
        let capacity = u64::from_le_bytes(slot[24..32].try_into().ok()?);
        let write_pos = u64::from_le_bytes(slot[32..40].try_into().ok()?);
        let first_seq = u64::from_le_bytes(slot[40..48].try_into().ok()?);
        let last_seq = u64::from_le_bytes(slot[48..56].try_into().ok()?);
        let dropped_events = u64::from_le_bytes(slot[56..64].try_into().ok()?);
        let dropped_bytes = u64::from_le_bytes(slot[64..72].try_into().ok()?);
        let base_ns = u64::from_le_bytes(slot[72..80].try_into().ok()?);
        let uncovered_head_last_seq = u64::from_le_bytes(slot[80..88].try_into().ok()?);
        let read_pos = u64::from_le_bytes(slot[88..96].try_into().ok()?);
        let uncovered_head_first_seq = u64::from_le_bytes(slot[96..104].try_into().ok()?);
        if file_len < RING_DATA_OFFSET || capacity != (file_len - RING_DATA_OFFSET) as u64 {
            return None;
        }
        if read_pos > write_pos || write_pos - read_pos > capacity {
            return None;
        }
        if first_seq > last_seq {
            return None;
        }
        Some(Self {
            version,
            flags,
            generation,
            capacity,
            write_pos,
            read_pos,
            first_seq,
            last_seq,
            dropped_events,
            dropped_bytes,
            base_ns,
            uncovered_head_last_seq,
            uncovered_head_first_seq,
            target_triple: String::new(),
        })
    }
}

#[derive(Debug, Clone)]
struct BatchMeta {
    start: u64,
    end: u64,
    first_seq: u64,
    last_seq: u64,
    events: u64,
}

#[derive(Debug, Clone)]
pub struct CompactRingWriter {
    buf: Vec<u8>,
    header: RingHeader,
    batches: VecDeque<BatchMeta>,
    compress: bool,
}

impl CompactRingWriter {
    pub fn new(capacity: usize, base_ns: u64, compress: bool) -> Result<Self, String> {
        if !(128..=MAX_SLMRUN02_BYTES).contains(&capacity) {
            return Err(format!("ring capacity {capacity} out of range [128, {MAX_SLMRUN02_BYTES}]"));
        }
        let header = RingHeader {
            version: SLMRNG01_VERSION,
            flags: RING_FLAG_COMPLETE,
            generation: 0,
            capacity: capacity as u64,
            write_pos: 0,
            read_pos: 0,
            first_seq: 0,
            last_seq: 0,
            dropped_events: 0,
            dropped_bytes: 0,
            base_ns,
            uncovered_head_last_seq: 0,
            uncovered_head_first_seq: 0,
            target_triple: String::new(),
        };
        let mut w = Self {
            buf: vec![0u8; RING_DATA_OFFSET + capacity],
            header,
            batches: VecDeque::new(),
            compress,
        };
        w.commit_header(false);
        Ok(w)
    }

    pub fn header(&self) -> &RingHeader {
        &self.header
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    pub fn mark_crash_dump(&mut self) {
        self.header.flags |= RING_FLAG_CRASH_DUMP;
        self.commit_header(true);
    }

    /// Writes a `REC_TAG_META` record carrying `target_triple` so recovered
    /// `SLMRNG01` rings preserve provenance and reject cross-target replay/PGO.
    pub fn set_target_triple(&mut self, triple: impl Into<String>) -> Result<usize, String> {
        let triple = triple.into();
        if triple.len() > 256 {
            return Err("ring target_triple exceeds 256 bytes".to_owned());
        }
        let prev_empty = self.header.target_triple.is_empty();
        self.header.target_triple = triple.clone();
        if triple.is_empty() && prev_empty {
            return Ok(0);
        }
        let body = crate::mini_json::Json::obj(vec![(
            "target_triple",
            crate::mini_json::Json::s(&triple),
        )])
        .to_compact()
        .into_bytes();
        self.write_framed(REC_TAG_META, 0u8, &body, 0, 0, 0)
    }

    /// Builds a `SLMRNG01` compact ring from an existing `RequestArchive`,
    /// preserving `header.target_triple` when non-empty.
    pub fn from_archive(
        archive: &RequestArchive,
        capacity: usize,
        compress: bool,
    ) -> Result<Self, String> {
        let mut w = Self::new(capacity, 0, compress)?;
        if !archive.header.target_triple.is_empty() {
            w.set_target_triple(&archive.header.target_triple)?;
        }
        if !archive.events.is_empty() {
            w.append_batch(&archive.events)?;
        }
        Ok(w)
    }

    fn write_framed(
        &mut self,
        tag: u8,
        flags: u8,
        body: &[u8],
        batch_first_seq: u64,
        batch_last_seq: u64,
        event_count: u64,
    ) -> Result<usize, String> {
        if body.len() > u32::MAX as usize - 1 {
            return Err("frame exceeds u32 frame length".to_owned());
        }
        let rec_len = RING_RECORD_HEADER_BYTES + body.len();
        let cap = self.header.capacity as usize;
        if rec_len > cap {
            return Err(format!("encoded frame ({rec_len} bytes) exceeds ring capacity ({cap})"));
        }
        let mut wp = self.header.write_pos;
        let phys = (wp as usize) % cap;
        let rem = cap - phys;
        let wrap_skip = if rec_len > rem { rem as u64 } else { 0 };
        let need_total = wrap_skip + rec_len as u64;
        while wp + need_total - self.header.read_pos > self.header.capacity {
            let Some(old) = self.batches.pop_front() else {
                return Err("ring invariant violated while evicting".to_owned());
            };
            self.header.dropped_events = self.header.dropped_events.saturating_add(old.events);
            self.header.dropped_bytes = self.header.dropped_bytes.saturating_add(old.end - old.start);
            if old.events > 0 {
                self.header.uncovered_head_first_seq = if self.header.uncovered_head_first_seq == 0 {
                    old.first_seq
                } else {
                    self.header.uncovered_head_first_seq.min(old.first_seq)
                };
                self.header.uncovered_head_last_seq = self.header.uncovered_head_last_seq.max(old.last_seq);
            }
            self.header.flags |= RING_FLAG_WRAPPED;
            self.header.flags &= !RING_FLAG_COMPLETE;
            self.header.read_pos = match self.batches.front() {
                Some(next) => next.start,
                None => wp + wrap_skip,
            };
        }
        if wrap_skip > 0 {
            if wrap_skip >= 4 {
                self.buf[RING_DATA_OFFSET + phys..RING_DATA_OFFSET + phys + 4]
                    .copy_from_slice(&WRAP_MARKER.to_le_bytes());
            } else {
                self.buf[RING_DATA_OFFSET + phys..RING_DATA_OFFSET + cap].fill(0);
            }
            wp += wrap_skip;
        }
        let start = wp;
        let off = RING_DATA_OFFSET + ((wp as usize) % cap);
        let mut rhdr = [0u8; RING_RECORD_HEADER_BYTES];
        rhdr[0..4].copy_from_slice(&(body.len() as u32).to_le_bytes());
        rhdr[4] = tag;
        rhdr[5] = flags;
        rhdr[6..8].copy_from_slice(&0u16.to_le_bytes());
        let mut csum_in = Vec::with_capacity(8 + body.len());
        csum_in.extend_from_slice(&rhdr[0..8]);
        csum_in.extend_from_slice(body);
        rhdr[8..16].copy_from_slice(&fnv1a64(&csum_in).to_le_bytes());
        self.buf[off..off + RING_RECORD_HEADER_BYTES].copy_from_slice(&rhdr);
        self.buf[off + RING_RECORD_HEADER_BYTES..off + rec_len].copy_from_slice(body);
        wp += rec_len as u64;
        self.batches.push_back(BatchMeta {
            start,
            end: wp,
            first_seq: batch_first_seq,
            last_seq: batch_last_seq,
            events: event_count,
        });
        if self.batches.len() == 1 && self.header.read_pos < start {
            self.header.read_pos = start;
        }
        self.header.write_pos = wp;
        if event_count > 0 {
            self.header.first_seq = if self.header.uncovered_head_last_seq > 0 {
                self.header.uncovered_head_last_seq.saturating_add(1)
            } else if self.header.first_seq == 0 {
                batch_first_seq
            } else {
                self.header.first_seq
            };
            self.header.last_seq = self.header.last_seq.max(batch_last_seq);
        }
        self.commit_header(true);
        Ok(rec_len)
    }

    /// Encodes `events` as one self-contained checksummed batch (with its own compact
    /// dictionary and optional `SLMCMP01` content compression), wrapping cleanly and
    /// recording exact evicted head ranges and counters.
    pub fn append_batch(&mut self, events: &[RequestEvent]) -> Result<usize, String> {
        if events.is_empty() {
            return Ok(0);
        }
        let mut prev_seq = 0u64;
        let mut prev_ns = self.header.base_ns;
        let raw = encode_batch_payload(events, &mut prev_seq, &mut prev_ns)?;
        let (flags, body) = if self.compress {
            let compressed = compress_bytes(&raw)?;
            if compressed.len() < raw.len() {
                (REC_FLAG_LZ, compressed)
            } else {
                (0u8, raw)
            }
        } else {
            (0u8, raw)
        };
        let batch_first_seq = events.first().map_or(0, |e| e.seq);
        let batch_last_seq = events.last().map_or(0, |e| e.seq);
        self.write_framed(REC_TAG_BATCH, flags, &body, batch_first_seq, batch_last_seq, events.len() as u64)
    }

    fn commit_header(&mut self, bump_gen: bool) {
        if bump_gen {
            self.header.generation = self.header.generation.saturating_add(1);
        }
        let slot_idx = (self.header.generation as usize) & 1;
        let off = slot_idx * RING_HEADER_SLOT_BYTES;
        let encoded = self.header.encode();
        self.buf[off..off + RING_HEADER_SLOT_BYTES].copy_from_slice(&encoded);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecoveredRing {
    pub header: RingHeader,
    pub events: Vec<RequestEvent>,
    pub uncovered_head: Option<UncoveredRange>,
    pub corrupt_tail_bytes: u64,
    pub complete: bool,
    pub recovered_header_slot: u8,
}

impl RecoveredRing {
    pub fn to_request_archive(&self) -> RequestArchive {
        let incomplete_reason = if self.corrupt_tail_bytes > 0 {
            Some("ring_corrupt_tail".to_owned())
        } else if self.uncovered_head.is_some() {
            Some("ring_wrap".to_owned())
        } else if !self.complete {
            Some("ring_incomplete".to_owned())
        } else {
            None
        };
        let header = RequestHeader {
            build_options: "ring".to_owned(),
            target_triple: self.header.target_triple.clone(),
            complete: self.complete,
            incomplete_reason,
            dropped_events: self.header.dropped_events,
            dropped_bytes: self.header.dropped_bytes,
            uncovered_head: self.uncovered_head.clone(),
            capture_tier: if (self.header.flags & RING_FLAG_WRAPPED) != 0 {
                "flight_history".to_owned()
            } else {
                "complete".to_owned()
            },
            ..RequestHeader::default()
        };
        let mut archive = RequestArchive::new(header);
        archive.events = self.events.clone();
        archive
    }
}

/// Recovers every intact checksummed record from a `SLMRNG01` ring image (e.g., mmap file
/// after `SIGKILL` or torn header write), picking the newest valid A/B header slot.
pub fn recover_ring(buf: &[u8]) -> Result<RecoveredRing, String> {
    if buf.len() < RING_DATA_OFFSET {
        return Err("ring image shorter than A/B header".to_owned());
    }
    let slot_a = RingHeader::decode(&buf[0..RING_HEADER_SLOT_BYTES], buf.len());
    let slot_b = RingHeader::decode(&buf[RING_HEADER_SLOT_BYTES..RING_DATA_OFFSET], buf.len());
    let (mut header, recovered_header_slot) = match (slot_a, slot_b) {
        (Some(a), Some(b)) => {
            if b.generation > a.generation {
                (b, 1u8)
            } else {
                (a, 0u8)
            }
        }
        (Some(a), None) => (a, 0u8),
        (None, Some(b)) => (b, 1u8),
        (None, None) => return Err("both SLMRNG01 header slots are invalid or corrupt".to_owned()),
    };

    let cap = header.capacity as usize;
    let mut events = Vec::new();
    let mut next_json_seq = header.first_seq.max(header.uncovered_head_last_seq.saturating_add(1));
    let mut pos = header.read_pos;
    let mut corrupt_tail_bytes = 0u64;
    let mut complete = (header.flags & RING_FLAG_COMPLETE) != 0 && header.uncovered_head_last_seq == 0;

    while pos < header.write_pos {
        let phys = (pos as usize) % cap;
        let rem = cap - phys;
        if rem < 4 {
            pos += rem as u64;
            continue;
        }
        let raw_len = u32::from_le_bytes(
            buf[RING_DATA_OFFSET + phys..RING_DATA_OFFSET + phys + 4]
                .try_into()
                .map_err(|_| "short ring read")?,
        );
        if raw_len == WRAP_MARKER {
            pos += rem as u64;
            continue;
        }
        if rem < RING_RECORD_HEADER_BYTES {
            corrupt_tail_bytes = header.write_pos - pos;
            complete = false;
            break;
        }
        let plen = raw_len as usize;
        let rec_len = match RING_RECORD_HEADER_BYTES.checked_add(plen) {
            Some(n) if plen > 0 && n <= rem && pos + n as u64 <= header.write_pos => n,
            _ => {
                corrupt_tail_bytes = header.write_pos - pos;
                complete = false;
                break;
            }
        };
        let off = RING_DATA_OFFSET + phys;
        let rhdr = &buf[off..off + RING_RECORD_HEADER_BYTES];
        let tag = rhdr[4];
        let flags = rhdr[5];
        let want_csum = u64::from_le_bytes(rhdr[8..16].try_into().map_err(|_| "bad csum")?);
        let body = &buf[off + RING_RECORD_HEADER_BYTES..off + rec_len];
        let mut csum_in = Vec::with_capacity(8 + body.len());
        csum_in.extend_from_slice(&rhdr[0..8]);
        csum_in.extend_from_slice(body);
        if (tag != REC_TAG_BATCH
            && tag != REC_TAG_JSON_EVENT
            && tag != REC_TAG_JSON_BATCH
            && tag != REC_TAG_META)
            || fnv1a64(&csum_in) != want_csum
        {
            corrupt_tail_bytes = header.write_pos - pos;
            complete = false;
            break;
        }
        let raw = if (flags & REC_FLAG_LZ) != 0 {
            match decompress_bytes(body) {
                Ok(d) => d,
                Err(_) => {
                    corrupt_tail_bytes = header.write_pos - pos;
                    complete = false;
                    break;
                }
            }
        } else {
            body.to_vec()
        };
        if tag == REC_TAG_BATCH {
            match decode_batch_payload(&raw, header.base_ns) {
                Ok(mut batch_events) => events.append(&mut batch_events),
                Err(_) => {
                    corrupt_tail_bytes = header.write_pos - pos;
                    complete = false;
                    break;
                }
            }
        } else if tag == REC_TAG_JSON_EVENT {
            let Ok(text) = std::str::from_utf8(&raw) else {
                corrupt_tail_bytes = header.write_pos - pos;
                complete = false;
                break;
            };
            let Ok(val) = crate::mini_json::parse(text) else {
                corrupt_tail_bytes = header.write_pos - pos;
                complete = false;
                break;
            };
            let kind_raw = u16::from_le_bytes([rhdr[6], rhdr[7]]);
            let seq = val.get("seq").and_then(Json::as_u64).unwrap_or_else(|| {
                let s = next_json_seq;
                next_json_seq = next_json_seq.saturating_add(1);
                s
            });
            match RequestEvent::from_json(seq, kind_raw, &val) {
                Ok(ev) => {
                    next_json_seq = next_json_seq.max(ev.seq.saturating_add(1));
                    events.push(ev);
                }
                Err(_) => {
                    corrupt_tail_bytes = header.write_pos - pos;
                    complete = false;
                    break;
                }
            }
        } else if tag == REC_TAG_JSON_BATCH {
            let mut bpos = 0usize;
            let mut ok = true;
            while bpos < raw.len() {
                if bpos + 14 > raw.len() {
                    ok = false;
                    break;
                }
                let kind_raw = u16::from_le_bytes([raw[bpos], raw[bpos + 1]]);
                let Ok(sb) = raw[bpos + 2..bpos + 10].try_into() else {
                    ok = false;
                    break;
                };
                let seq = u64::from_le_bytes(sb);
                let Ok(lb) = raw[bpos + 10..bpos + 14].try_into() else {
                    ok = false;
                    break;
                };
                let elen = u32::from_le_bytes(lb) as usize;
                let Some(end) = (bpos + 14).checked_add(elen) else {
                    ok = false;
                    break;
                };
                if end > raw.len() {
                    ok = false;
                    break;
                }
                let Some(val) = std::str::from_utf8(&raw[bpos + 14..end])
                    .ok()
                    .and_then(|t| crate::mini_json::parse(t).ok())
                else {
                    ok = false;
                    break;
                };
                match RequestEvent::from_json(seq, kind_raw, &val) {
                    Ok(ev) => {
                        next_json_seq = next_json_seq.max(ev.seq.saturating_add(1));
                        events.push(ev);
                    }
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
                bpos = end;
            }
            if !ok {
                corrupt_tail_bytes = header.write_pos - pos;
                complete = false;
                break;
            }
        } else if tag == REC_TAG_META {
            let Some(triple) = std::str::from_utf8(&raw)
                .ok()
                .and_then(|t| crate::mini_json::parse(t).ok())
                .and_then(|v| v.get("target_triple").and_then(Json::as_str).map(str::to_owned))
                .filter(|s| s.len() <= 256)
            else {
                corrupt_tail_bytes = header.write_pos - pos;
                complete = false;
                break;
            };
            header.target_triple = triple;
        } else {
            corrupt_tail_bytes = header.write_pos - pos;
            complete = false;
            break;
        }
        pos += rec_len as u64;
    }

    let uncovered_head = if header.uncovered_head_last_seq > 0 {
        Some(UncoveredRange {
            first_seq: if header.uncovered_head_first_seq > 0 {
                header.uncovered_head_first_seq
            } else {
                1
            },
            last_seq: header.uncovered_head_last_seq,
            reason: if (header.flags & RING_FLAG_WRAPPED) != 0 {
                "ring_wrap".to_owned()
            } else {
                "ring_dropped".to_owned()
            },
            dropped_events: header.dropped_events,
            dropped_bytes: header.dropped_bytes,
        })
    } else {
        None
    };

    Ok(RecoveredRing {
        header,
        events,
        uncovered_head,
        corrupt_tail_bytes,
        complete,
        recovered_header_slot,
    })
}

struct BatchEnc {
    dict: HashMap<String, u32>,
    schemas: HashMap<Vec<u32>, u32>,
    last_num: HashMap<(u32, usize), u64>,
    meta_out: Vec<u8>,
    out: Vec<u8>,
}

impl BatchEnc {
    fn intern(&mut self, s: &str) -> u32 {
        if let Some(&id) = self.dict.get(s) {
            return id;
        }
        let id = self.dict.len() as u32 + 1;
        self.dict.insert(s.to_owned(), id);
        self.meta_out.push(ENTRY_DICT);
        write_uvarint(&mut self.meta_out, u64::from(id));
        write_uvarint(&mut self.meta_out, s.len() as u64);
        self.meta_out.extend_from_slice(s.as_bytes());
        id
    }

    fn intern_schema(&mut self, keys: Vec<u32>) -> u32 {
        if let Some(&id) = self.schemas.get(&keys) {
            return id;
        }
        let id = self.schemas.len() as u32 + 1;
        self.meta_out.push(ENTRY_SCHEMA);
        write_uvarint(&mut self.meta_out, u64::from(id));
        write_uvarint(&mut self.meta_out, keys.len() as u64);
        for k in &keys {
            write_uvarint(&mut self.meta_out, u64::from(*k));
        }
        self.schemas.insert(keys, id);
        id
    }

    fn encode_json(&mut self, val: &Json, ctx: (u32, usize)) {
        match val {
            Json::Null => self.out.push(JV_NULL),
            Json::Bool(false) => self.out.push(JV_FALSE),
            Json::Bool(true) => self.out.push(JV_TRUE),
            Json::Uint(0) => self.out.push(JV_ZERO_U),
            Json::Int(0) => self.out.push(JV_ZERO_I),
            Json::Uint(u) => {
                let prev = self.last_num.insert(ctx, *u).unwrap_or(0);
                self.out.push(JV_UINT_DELTA);
                write_svarint(&mut self.out, u.wrapping_sub(prev) as i64);
            }
            Json::Int(i) => {
                let bits = *i as u64;
                let prev = self.last_num.insert(ctx, bits).unwrap_or(0);
                self.out.push(JV_INT_DELTA);
                write_svarint(&mut self.out, bits.wrapping_sub(prev) as i64);
            }
            Json::Float(f) => {
                self.out.push(JV_F64);
                self.out.extend_from_slice(&f.to_bits().to_le_bytes());
            }
            Json::Str(s) => {
                let id = self.intern(s);
                self.out.push(JV_STR);
                write_uvarint(&mut self.out, u64::from(id));
            }
            Json::Arr(items) => {
                self.out.push(JV_ARR);
                write_uvarint(&mut self.out, items.len() as u64);
                for item in items {
                    self.encode_json(item, ctx);
                }
            }
            Json::Obj(map) => {
                let keys: Vec<u32> = map.keys().map(|k| self.intern(k)).collect();
                let sid = self.intern_schema(keys);
                self.out.push(JV_OBJ);
                write_uvarint(&mut self.out, u64::from(sid));
                for (fidx, v) in map.values().enumerate() {
                    self.encode_json(v, (sid, fidx));
                }
            }
        }
    }
}

fn encode_batch_payload(
    events: &[RequestEvent],
    prev_seq: &mut u64,
    prev_ns: &mut u64,
) -> Result<Vec<u8>, String> {
    let mut enc = BatchEnc {
        dict: HashMap::new(),
        schemas: HashMap::new(),
        last_num: HashMap::new(),
        meta_out: Vec::with_capacity(events.len() * 8),
        out: Vec::with_capacity(events.len() * 16),
    };
    let mut prev_req = 0u32;
    let mut prev_span = 0u32;
    let mut prev_handle = 0u64;

    for ev in events {
        let req_sym = if ev.request_id.is_empty() { 0 } else { enc.intern(&ev.request_id) };
        let span_sym = match &ev.span {
            Some(sp) => {
                if sp.file.contains('\0') || sp.func.contains('\0') {
                    return Err("span file/func must not contain NUL".to_owned());
                }
                let encoded = format!("{}\0{}\0{}\0{}", sp.file, sp.line, sp.col, sp.func);
                enc.intern(&encoded)
            }
            None => 0,
        };
        let caller_syms: Vec<u32> = ev.callers.iter().map(|c| enc.intern(c)).collect();
        let seq_delta = ev.seq.wrapping_sub(*prev_seq);
        *prev_seq = ev.seq;

        let mut flags = 0u8;
        if seq_delta == 1 { flags |= EVF_SEQ_STEP_1; }
        if ev.monotonic_ns.is_some() { flags |= EVF_HAS_NS; }
        if ev.handle.is_some() { flags |= EVF_HAS_HANDLE; }
        if ev.task_id != 0 { flags |= EVF_NONZERO_TASK; }
        if req_sym == prev_req { flags |= EVF_SAME_REQ; }
        if span_sym == prev_span { flags |= EVF_SAME_SPAN; }
        if !caller_syms.is_empty() { flags |= EVF_HAS_CALLERS; }

        enc.out.push(ENTRY_EVENT);
        enc.out.push(flags);
        write_uvarint(&mut enc.out, u64::from(ev.kind as u16));
        if (flags & EVF_SEQ_STEP_1) == 0 {
            write_uvarint(&mut enc.out, seq_delta);
        }
        if let Some(ns) = ev.monotonic_ns {
            write_svarint(&mut enc.out, ns.wrapping_sub(*prev_ns) as i64);
            *prev_ns = ns;
        }
        if let Some(h) = ev.handle {
            let packed = h.pack();
            write_svarint(&mut enc.out, packed.wrapping_sub(prev_handle) as i64);
            prev_handle = packed;
        }
        if (flags & EVF_NONZERO_TASK) != 0 {
            write_uvarint(&mut enc.out, u64::from(ev.task_id));
        }
        if (flags & EVF_SAME_REQ) == 0 {
            write_uvarint(&mut enc.out, u64::from(req_sym));
            prev_req = req_sym;
        }
        if (flags & EVF_SAME_SPAN) == 0 {
            write_uvarint(&mut enc.out, u64::from(span_sym));
            prev_span = span_sym;
        }
        if (flags & EVF_HAS_CALLERS) != 0 {
            write_uvarint(&mut enc.out, caller_syms.len() as u64);
            for cid in caller_syms {
                write_uvarint(&mut enc.out, u64::from(cid));
            }
        }
        enc.encode_json(&ev.payload, (0, 0));
    }
    enc.meta_out.extend_from_slice(&enc.out);
    Ok(enc.meta_out)
}

struct BatchDec<'a> {
    raw: &'a [u8],
    pos: usize,
    dict: Vec<String>,
    schemas: Vec<Vec<u32>>,
    last_num: HashMap<(u32, usize), u64>,
}

impl<'a> BatchDec<'a> {
    fn lookup(&self, id: u64) -> Result<&str, String> {
        let idx = usize::try_from(id).map_err(|_| "bad dict id")?;
        if idx == 0 || idx > self.dict.len() {
            return Err(format!("undefined dict id {id}"));
        }
        Ok(&self.dict[idx - 1])
    }

    fn decode_json(&mut self, ctx: (u32, usize), depth: u32) -> Result<Json, String> {
        if depth > 64 || self.pos >= self.raw.len() {
            return Err("truncated or too-deep JSON value".to_owned());
        }
        let tag = self.raw[self.pos];
        self.pos += 1;
        match tag {
            JV_NULL => Ok(Json::Null),
            JV_FALSE => Ok(Json::Bool(false)),
            JV_TRUE => Ok(Json::Bool(true)),
            JV_ZERO_U => Ok(Json::Uint(0)),
            JV_ZERO_I => Ok(Json::Int(0)),
            JV_UINT_DELTA => {
                let d = read_svarint(self.raw, &mut self.pos)?;
                let prev = self.last_num.get(&ctx).copied().unwrap_or(0);
                let v = prev.wrapping_add(d as u64);
                self.last_num.insert(ctx, v);
                Ok(Json::Uint(v))
            }
            JV_INT_DELTA => {
                let d = read_svarint(self.raw, &mut self.pos)?;
                let prev = self.last_num.get(&ctx).copied().unwrap_or(0);
                let v = prev.wrapping_add(d as u64);
                self.last_num.insert(ctx, v);
                Ok(Json::Int(v as i64))
            }
            JV_F64 => {
                if self.pos + 8 > self.raw.len() {
                    return Err("truncated f64".to_owned());
                }
                let bits = u64::from_le_bytes(self.raw[self.pos..self.pos + 8].try_into().map_err(|_| "bad f64")?);
                self.pos += 8;
                Ok(Json::Float(f64::from_bits(bits)))
            }
            JV_STR => {
                let id = read_uvarint(self.raw, &mut self.pos)?;
                Ok(Json::Str(self.lookup(id)?.to_owned()))
            }
            JV_ARR => {
                let n = usize::try_from(read_uvarint(self.raw, &mut self.pos)?).map_err(|_| "bad arr len")?;
                if n > 100_000 {
                    return Err("array exceeds safety bound".to_owned());
                }
                let mut items = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    items.push(self.decode_json(ctx, depth + 1)?);
                }
                Ok(Json::Arr(items))
            }
            JV_OBJ => {
                let sid_u64 = read_uvarint(self.raw, &mut self.pos)?;
                let sid = usize::try_from(sid_u64).map_err(|_| "bad schema id")?;
                if sid == 0 || sid > self.schemas.len() {
                    return Err(format!("undefined schema id {sid_u64}"));
                }
                let key_ids = self.schemas[sid - 1].clone();
                let mut map = std::collections::BTreeMap::new();
                for (fidx, kid) in key_ids.into_iter().enumerate() {
                    let key = self.lookup(u64::from(kid))?.to_owned();
                    let val = self.decode_json((sid as u32, fidx), depth + 1)?;
                    map.insert(key, val);
                }
                Ok(Json::Obj(map))
            }
            _ => Err(format!("unknown json value tag {tag}")),
        }
    }
}

fn decode_batch_payload(raw: &[u8], base_ns: u64) -> Result<Vec<RequestEvent>, String> {
    let mut dec = BatchDec {
        raw,
        pos: 0,
        dict: Vec::new(),
        schemas: Vec::new(),
        last_num: HashMap::new(),
    };
    let mut events = Vec::new();
    let mut prev_seq = 0u64;
    let mut prev_ns = base_ns;
    let mut prev_req = 0u32;
    let mut prev_span = 0u32;
    let mut prev_handle = 0u64;

    while dec.pos < dec.raw.len() {
        let tag = dec.raw[dec.pos];
        dec.pos += 1;
        match tag {
            ENTRY_DICT => {
                let id = read_uvarint(dec.raw, &mut dec.pos)?;
                let len = usize::try_from(read_uvarint(dec.raw, &mut dec.pos)?).map_err(|_| "bad str len")?;
                if dec.pos + len > dec.raw.len() || id as usize != dec.dict.len() + 1 {
                    return Err("corrupt dict entry".to_owned());
                }
                let s = std::str::from_utf8(&dec.raw[dec.pos..dec.pos + len])
                    .map_err(|_| "non-utf8 dict entry")?
                    .to_owned();
                dec.pos += len;
                dec.dict.push(s);
            }
            ENTRY_SCHEMA => {
                let id = read_uvarint(dec.raw, &mut dec.pos)?;
                let n = usize::try_from(read_uvarint(dec.raw, &mut dec.pos)?).map_err(|_| "bad schema len")?;
                if id as usize != dec.schemas.len() + 1 || n > 10_000 {
                    return Err("corrupt schema entry".to_owned());
                }
                let mut keys = Vec::with_capacity(n);
                for _ in 0..n {
                    let kid = u32::try_from(read_uvarint(dec.raw, &mut dec.pos)?).map_err(|_| "bad key id")?;
                    let _ = dec.lookup(u64::from(kid))?;
                    keys.push(kid);
                }
                dec.schemas.push(keys);
            }
            ENTRY_EVENT => {
                if dec.pos >= dec.raw.len() {
                    return Err("truncated event flags".to_owned());
                }
                let flags = dec.raw[dec.pos];
                dec.pos += 1;
                let kind_val = read_uvarint(dec.raw, &mut dec.pos)?;
                let kind_u16 = u16::try_from(kind_val).map_err(|_| "bad kind")?;
                let kind = RunEventKind::from_u16(kind_u16)
                    .ok_or_else(|| format!("unknown event kind {kind_val}"))?;
                let seq_delta = if (flags & EVF_SEQ_STEP_1) != 0 {
                    1
                } else {
                    read_uvarint(dec.raw, &mut dec.pos)?
                };
                let seq = prev_seq.wrapping_add(seq_delta);
                prev_seq = seq;
                let monotonic_ns = if (flags & EVF_HAS_NS) != 0 {
                    let dt = read_svarint(dec.raw, &mut dec.pos)?;
                    let ns = prev_ns.wrapping_add(dt as u64);
                    prev_ns = ns;
                    Some(ns)
                } else {
                    None
                };
                let handle = if (flags & EVF_HAS_HANDLE) != 0 {
                    let dh = read_svarint(dec.raw, &mut dec.pos)?;
                    let packed = prev_handle.wrapping_add(dh as u64);
                    prev_handle = packed;
                    Some(
                        LogicalHandle::unpack(packed)
                            .ok_or_else(|| "invalid handle in ring".to_owned())?,
                    )
                } else {
                    None
                };
                let task_id = if (flags & EVF_NONZERO_TASK) != 0 {
                    u32::try_from(read_uvarint(dec.raw, &mut dec.pos)?)
                        .map_err(|_| "task_id overflows u32")?
                } else {
                    0
                };
                let req_sym = if (flags & EVF_SAME_REQ) != 0 {
                    prev_req
                } else {
                    let id = u32::try_from(read_uvarint(dec.raw, &mut dec.pos)?).map_err(|_| "bad req id")?;
                    prev_req = id;
                    id
                };
                let request_id = if req_sym == 0 {
                    String::new()
                } else {
                    dec.lookup(u64::from(req_sym))?.to_owned()
                };
                let span_sym = if (flags & EVF_SAME_SPAN) != 0 {
                    prev_span
                } else {
                    let id = u32::try_from(read_uvarint(dec.raw, &mut dec.pos)?).map_err(|_| "bad span id")?;
                    prev_span = id;
                    id
                };
                let span = if span_sym == 0 {
                    None
                } else {
                    let raw_sp = dec.lookup(u64::from(span_sym))?;
                    let mut parts = raw_sp.splitn(4, '\0');
                    let file = parts.next().ok_or("bad span file")?.to_owned();
                    let line = parts.next().ok_or("bad span line")?.parse::<u32>().map_err(|_| "bad span line")?;
                    let col = parts.next().ok_or("bad span col")?.parse::<u32>().map_err(|_| "bad span col")?;
                    let func = parts.next().ok_or("bad span func")?.to_owned();
                    Some(SpanRef { file, line, col, func })
                };
                let callers = if (flags & EVF_HAS_CALLERS) != 0 {
                    let n_callers = usize::try_from(read_uvarint(dec.raw, &mut dec.pos)?)
                        .map_err(|_| "bad callers len")?;
                    if n_callers > 1024 {
                        return Err("too many callers".to_owned());
                    }
                    let mut out = Vec::with_capacity(n_callers);
                    for _ in 0..n_callers {
                        let cid = read_uvarint(dec.raw, &mut dec.pos)?;
                        out.push(dec.lookup(cid)?.to_owned());
                    }
                    out
                } else {
                    Vec::new()
                };
                let payload = dec.decode_json((0, 0), 0)?;
                events.push(RequestEvent {
                    seq,
                    kind,
                    task_id,
                    request_id,
                    handle,
                    monotonic_ns,
                    span,
                    callers,
                    payload,
                });
            }
            _ => return Err(format!("unknown batch entry tag {tag}")),
        }
    }
    Ok(events)
}

fn write_uvarint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(((v as u8) & 0x7f) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn read_uvarint(raw: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut val = 0u64;
    let mut shift = 0u32;
    loop {
        if *pos >= raw.len() || shift >= 70 {
            return Err("truncated or overflowing varint".to_owned());
        }
        let b = raw[*pos];
        *pos += 1;
        val |= u64::from(b & 0x7f) << shift;
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
    }
}

fn write_svarint(out: &mut Vec<u8>, v: i64) {
    let zz = ((v << 1) ^ (v >> 63)) as u64;
    write_uvarint(out, zz);
}

fn read_svarint(raw: &[u8], pos: &mut usize) -> Result<i64, String> {
    let zz = read_uvarint(raw, pos)?;
    Ok(((zz >> 1) as i64) ^ -((zz & 1) as i64))
}
