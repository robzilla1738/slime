//! Lock-free per-task capability and synchronization flight recorder.

use std::io;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

/// Magic header for serialized prototype `.slimerun` traces.
pub const TRACE_MAGIC: &[u8; 8] = b"SLMRUN01";

/// Event tags written into per-task lock-free rings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum EventKind {
    /// Capability invocation and return payload or content digest.
    CapCall = 1,
    /// Bounded channel send with global ticket sequence number.
    ChanSend = 2,
    /// Bounded channel receive with global ticket sequence number.
    ChanRecv = 3,
    /// Lock or barrier synchronization point with ticket sequence number.
    SyncTick = 4,
    /// Trap or assertion failure recorded at the end of a failing run.
    Trap = 5,
}

impl EventKind {
    fn from_u16(raw: u16) -> Option<Self> {
        match raw {
            1 => Some(Self::CapCall),
            2 => Some(Self::ChanSend),
            3 => Some(Self::ChanRecv),
            4 => Some(Self::SyncTick),
            5 => Some(Self::Trap),
            _ => None,
        }
    }
}

/// Capability identifiers recorded at external boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum CapId {
    /// Loopback or OS network socket capability.
    Net = 1,
    /// Filesystem directory and file read capability.
    Fs = 2,
    /// Monotonic clock / simulation timestep capability.
    Clock = 3,
    /// Seeded or OS randomness capability.
    Random = 4,
    /// User/frame input capability.
    Input = 5,
}

impl CapId {
    /// Human-readable capability name for diagnostics.
    pub fn name(self) -> &'static str {
        match self {
            Self::Net => "Net",
            Self::Fs => "Fs",
            Self::Clock => "Clock",
            Self::Random => "Random",
            Self::Input => "Input",
        }
    }
}

/// Decoded flight-recorder event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Lamport/ticket sequence for cross-task ordering (0 for thread-local cap calls).
    pub seq: u64,
    /// Owning task/worker identifier.
    pub task_id: u32,
    /// Event category.
    pub kind: EventKind,
    /// Capability ID for `CapCall` events (0 otherwise).
    pub cap: u16,
    /// Method ID within the capability (or channel/barrier ID).
    pub method: u16,
    /// Canonical hash of the call arguments.
    pub args_hash: u64,
    /// Raw return or synchronization payload words.
    pub payload: Vec<u64>,
}

/// Cache-line-isolated atomic wrapper preventing false sharing across worker rings.
#[derive(Default)]
#[repr(align(64))]
pub struct CachePadded<T>(pub T);

/// Per-task power-of-two lock-free ring buffer.
///
/// One producer writes payload words with `Relaxed` stores and publishes the
/// updated word cursor with a `Release` store. Any reader snapshots the cursor
/// with `Acquire` without blocking the producer.
pub struct TaskRing {
    task_id: u32,
    mask: usize,
    words: Box<[AtomicU64]>,
    write_cursor: CachePadded<AtomicUsize>,
    local_cursor: usize,
    events: u64,
    bytes: u64,
    dropped: u64,
}

impl TaskRing {
    /// Allocates a ring holding `capacity_bytes` rounded up to a power of two (minimum 4 KiB).
    pub fn new(task_id: u32, capacity_bytes: usize) -> Self {
        let min_words = (capacity_bytes.max(4096) / 8).next_power_of_two();
        let words: Vec<AtomicU64> = (0..min_words).map(|_| AtomicU64::new(0)).collect();
        Self {
            task_id,
            mask: min_words - 1,
            words: words.into_boxed_slice(),
            write_cursor: CachePadded(AtomicUsize::new(0)),
            local_cursor: 0,
            events: 0,
            bytes: 0,
            dropped: 0,
        }
    }

    /// Resets cursors and counters between benchmark trials without reallocating.
    pub fn reset(&mut self) {
        self.local_cursor = 0;
        self.write_cursor.0.store(0, Ordering::Release);
        self.events = 0;
        self.bytes = 0;
        self.dropped = 0;
    }

    /// Appends a fixed 4-word (32-byte) capability or sync event with immediate Release publish.
    #[inline(always)]
    pub fn record_compact(
        &mut self,
        seq: u64,
        kind: EventKind,
        cap: u16,
        method: u16,
        args_hash: u64,
        value: u64,
    ) {
        let header = pack_header(kind, cap, method, 1);
        let base = self.local_cursor;
        let mask = self.mask;
        self.words[base & mask].store(header, Ordering::Relaxed);
        self.words[(base + 1) & mask].store(seq, Ordering::Relaxed);
        self.words[(base + 2) & mask].store(args_hash, Ordering::Relaxed);
        self.words[(base + 3) & mask].store(value, Ordering::Relaxed);
        let next = base + 4;
        self.local_cursor = next;
        self.write_cursor.0.store(next, Ordering::Release);
        self.events += 1;
        self.bytes += 32;
    }

    /// Appends a 2-word (16-byte) sync ticket event, flushing `write_cursor` every 64 events.
    #[inline(always)]
    pub fn record_sync_batched(&mut self, seq: u64, kind: EventKind, value: u64) {
        let header = (seq << 16) | u64::from(kind as u16);
        let base = self.local_cursor;
        let mask = self.mask;
        self.words[base & mask].store(header, Ordering::Relaxed);
        self.words[(base + 1) & mask].store(value, Ordering::Relaxed);
        let next = base + 2;
        self.local_cursor = next;
        self.events += 1;
        self.bytes += 16;
        if (self.events & 63) == 0 {
            self.write_cursor.0.store(next, Ordering::Release);
        }
    }

    /// Publishes any pending batched writes to concurrent readers.
    #[inline(always)]
    pub fn flush_cursor(&self) {
        self.write_cursor.0.store(self.local_cursor, Ordering::Release);
    }

    /// Appends a variable-payload event (e.g., inline network bytes) into the ring.
    #[inline]
    pub fn record_bytes(
        &mut self,
        seq: u64,
        kind: EventKind,
        cap: CapId,
        method: u16,
        args_hash: u64,
        payload: &[u8],
    ) {
        let word_count = payload.len().div_ceil(8);
        let total_words = 3 + word_count;
        if total_words > self.words.len() || word_count > u16::MAX as usize {
            self.dropped += 1;
            return;
        }
        let header = pack_header(kind, cap as u16, method, word_count as u16);
        let base = self.local_cursor;
        let mask = self.mask;
        self.words[base & mask].store(header, Ordering::Relaxed);
        self.words[(base + 1) & mask].store(seq, Ordering::Relaxed);
        self.words[(base + 2) & mask].store(args_hash, Ordering::Relaxed);
        let mut i = 0;
        let mut offset = 0;
        while i < word_count {
            let mut chunk = [0u8; 8];
            let end = (offset + 8).min(payload.len());
            chunk[..end - offset].copy_from_slice(&payload[offset..end]);
            self.words[(base + 3 + i) & mask]
                .store(u64::from_le_bytes(chunk), Ordering::Relaxed);
            i += 1;
            offset = end;
        }
        let next = base + total_words;
        self.local_cursor = next;
        self.write_cursor.0.store(next, Ordering::Release);
        self.events += 1;
        self.bytes += (total_words * 8) as u64;
    }

    /// Returns ring counters `(events, bytes, dropped)`.
    pub fn stats(&self) -> RingStats {
        let capacity_bytes = (self.words.len() * 8) as u64;
        let wrapped = self.bytes > capacity_bytes;
        RingStats {
            events: self.events,
            bytes: self.bytes,
            dropped: self.dropped,
            wrapped,
        }
    }

    /// Decodes all currently retained events (assumes the ring has not wrapped).
    pub fn decode_all(&self) -> Result<Vec<Event>, io::Error> {
        let end = self.write_cursor.0.load(Ordering::Acquire);
        let cap = self.words.len();
        if end > cap {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("task {} ring wrapped ({} words > {})", self.task_id, end, cap),
            ));
        }
        let mut events = Vec::new();
        let mut idx = 0;
        while idx < end {
            if idx + 3 > end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "truncated event header in ring",
                ));
            }
            let header = self.words[idx].load(Ordering::Relaxed);
            let (kind_raw, cap_id, method, payload_words) = unpack_header(header);
            let kind = EventKind::from_u16(kind_raw).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, format!("unknown event kind {kind_raw}"))
            })?;
            let pwords = payload_words as usize;
            if idx + 3 + pwords > end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "truncated event payload in ring",
                ));
            }
            let seq = self.words[idx + 1].load(Ordering::Relaxed);
            let args_hash = self.words[idx + 2].load(Ordering::Relaxed);
            let mut payload = Vec::with_capacity(pwords);
            for j in 0..pwords {
                payload.push(self.words[idx + 3 + j].load(Ordering::Relaxed));
            }
            events.push(Event {
                seq,
                task_id: self.task_id,
                kind,
                cap: cap_id,
                method,
                args_hash,
                payload,
            });
            idx += 3 + pwords;
        }
        Ok(events)
    }

    /// Returns this ring's task ID.
    pub fn task_id(&self) -> u32 {
        self.task_id
    }
}

/// Summary counters collected from a single task ring.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RingStats {
    /// Total events written.
    pub events: u64,
    /// Total bytes written (headers + payload words).
    pub bytes: u64,
    /// Events rejected because a single payload exceeded ring capacity.
    pub dropped: u64,
    /// Whether the ring wrapped past its allocated capacity during the run.
    pub wrapped: bool,
}

impl RingStats {
    /// Adds another ring's counters into this aggregate.
    pub fn merge(&mut self, other: RingStats) {
        self.events += other.events;
        self.bytes += other.bytes;
        self.dropped += other.dropped;
        self.wrapped |= other.wrapped;
    }
}

/// Shared global ordering clock used solely at cross-task sync boundaries.
#[derive(Default)]
pub struct LamportClock {
    next: CachePadded<AtomicU64>,
}

impl LamportClock {
    /// Creates a clock starting at ticket `1`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            next: CachePadded(AtomicU64::new(1)),
        })
    }

    /// Allocates the next monotonic synchronization ticket without locking.
    #[inline(always)]
    pub fn tick(&self) -> u64 {
        self.next.0.fetch_add(1, Ordering::Relaxed)
    }
}

/// Serialized multi-task trace archive used by the differential replayer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceArchive {
    /// Initial deterministic seed for the workload.
    pub seed: u64,
    /// Identifier/hash of the recorded function or schema version.
    pub target_hash: u64,
    /// Per-task event streams captured from the run.
    pub streams: Vec<(u32, Vec<Event>)>,
}

impl TraceArchive {
    /// Encodes this trace into a compact self-contained binary blob.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(TRACE_MAGIC);
        out.extend_from_slice(&self.seed.to_le_bytes());
        out.extend_from_slice(&self.target_hash.to_le_bytes());
        out.extend_from_slice(&(self.streams.len() as u32).to_le_bytes());
        for (task_id, events) in &self.streams {
            out.extend_from_slice(&task_id.to_le_bytes());
            out.extend_from_slice(&(events.len() as u32).to_le_bytes());
            for ev in events {
                out.extend_from_slice(&ev.seq.to_le_bytes());
                out.extend_from_slice(&(ev.kind as u16).to_le_bytes());
                out.extend_from_slice(&ev.cap.to_le_bytes());
                out.extend_from_slice(&ev.method.to_le_bytes());
                out.extend_from_slice(&(ev.payload.len() as u16).to_le_bytes());
                out.extend_from_slice(&ev.args_hash.to_le_bytes());
                for word in &ev.payload {
                    out.extend_from_slice(&word.to_le_bytes());
                }
            }
        }
        out
    }

    /// Decodes a binary blob produced by [`Self::encode`].
    pub fn decode(bytes: &[u8]) -> Result<Self, io::Error> {
        let mut cur = 0usize;
        let magic = read_slice(bytes, &mut cur, 8)?;
        if magic != TRACE_MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad trace magic"));
        }
        let seed = read_u64(bytes, &mut cur)?;
        let target_hash = read_u64(bytes, &mut cur)?;
        let stream_count = read_u32(bytes, &mut cur)? as usize;
        let mut streams = Vec::with_capacity(stream_count);
        for _ in 0..stream_count {
            let task_id = read_u32(bytes, &mut cur)?;
            let event_count = read_u32(bytes, &mut cur)? as usize;
            let mut events = Vec::with_capacity(event_count);
            for _ in 0..event_count {
                let seq = read_u64(bytes, &mut cur)?;
                let kind_raw = read_u16(bytes, &mut cur)?;
                let kind = EventKind::from_u16(kind_raw).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unknown trace event kind {kind_raw}"),
                    )
                })?;
                let cap = read_u16(bytes, &mut cur)?;
                let method = read_u16(bytes, &mut cur)?;
                let plen = read_u16(bytes, &mut cur)? as usize;
                let args_hash = read_u64(bytes, &mut cur)?;
                let mut payload = Vec::with_capacity(plen);
                for _ in 0..plen {
                    payload.push(read_u64(bytes, &mut cur)?);
                }
                events.push(Event {
                    seq,
                    task_id,
                    kind,
                    cap,
                    method,
                    args_hash,
                    payload,
                });
            }
            streams.push((task_id, events));
        }
        if cur != bytes.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "trailing bytes after trace archive",
            ));
        }
        Ok(Self {
            seed,
            target_hash,
            streams,
        })
    }
}

/// Fast deterministic FNV-1a 64-bit hash used for canonical argument/content digests.
#[inline]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// 4-lane word-wide deterministic content hash (models BLAKE3/XXH3 throughput without external crates).
#[inline]
pub fn fast_hash64(bytes: &[u8]) -> u64 {
    const K0: u64 = 0x9e37_79b9_7f4a_7c15;
    const K1: u64 = 0xbf58_476d_1ce4_e5b9;
    const K2: u64 = 0x94d0_49bb_1331_11eb;
    const K3: u64 = 0xd6e8_feb8_6659_fd93;
    let mut a = K0 ^ (bytes.len() as u64);
    let mut b = K1;
    let mut c = K2;
    let mut d = K3;
    let mut chunks = bytes.chunks_exact(32);
    for ch in &mut chunks {
        let w0 = u64::from_le_bytes([ch[0], ch[1], ch[2], ch[3], ch[4], ch[5], ch[6], ch[7]]);
        let w1 = u64::from_le_bytes([ch[8], ch[9], ch[10], ch[11], ch[12], ch[13], ch[14], ch[15]]);
        let w2 = u64::from_le_bytes([ch[16], ch[17], ch[18], ch[19], ch[20], ch[21], ch[22], ch[23]]);
        let w3 = u64::from_le_bytes([ch[24], ch[25], ch[26], ch[27], ch[28], ch[29], ch[30], ch[31]]);
        a = (a ^ w0).wrapping_mul(K1).rotate_left(27);
        b = (b ^ w1).wrapping_mul(K2).rotate_left(29);
        c = (c ^ w2).wrapping_mul(K3).rotate_left(31);
        d = (d ^ w3).wrapping_mul(K0).rotate_left(33);
    }
    let mut h = a ^ b.rotate_left(13) ^ c.rotate_left(29) ^ d.rotate_left(47);
    for &byte in chunks.remainder() {
        h = (h ^ u64::from(byte)).wrapping_mul(K2);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(K1);
    h ^= h >> 27;
    h = h.wrapping_mul(K2);
    h ^ (h >> 31)
}

#[inline(always)]
fn pack_header(kind: EventKind, cap: u16, method: u16, payload_words: u16) -> u64 {
    u64::from(kind as u16)
        | (u64::from(cap) << 16)
        | (u64::from(method) << 32)
        | (u64::from(payload_words) << 48)
}

#[inline(always)]
fn unpack_header(header: u64) -> (u16, u16, u16, u16) {
    (
        (header & 0xffff) as u16,
        ((header >> 16) & 0xffff) as u16,
        ((header >> 32) & 0xffff) as u16,
        ((header >> 48) & 0xffff) as u16,
    )
}

fn read_slice<'a>(bytes: &'a [u8], cur: &mut usize, n: usize) -> Result<&'a [u8], io::Error> {
    let end = cur
        .checked_add(n)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "trace offset overflow"))?;
    if end > bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "truncated trace archive",
        ));
    }
    let slice = &bytes[*cur..end];
    *cur = end;
    Ok(slice)
}

fn read_u64(bytes: &[u8], cur: &mut usize) -> Result<u64, io::Error> {
    let s = read_slice(bytes, cur, 8)?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn read_u32(bytes: &[u8], cur: &mut usize) -> Result<u32, io::Error> {
    let s = read_slice(bytes, cur, 4)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u16(bytes: &[u8], cur: &mut usize) -> Result<u16, io::Error> {
    let s = read_slice(bytes, cur, 2)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}
