//! Unified cross-machine trace recording (`SLMDRP01`) and offline deterministic replay.
//!
//! Each independent node/process writes its own [`NodeTraceLog`]. [`UnifiedRecording::merge`]
//! merges all node logs into a single causally ordered archive, and
//! [`verify_and_replay_offline`] fails closed with [`ReplayVerdict::Inconclusive`] whenever
//! coverage is incomplete, events were dropped, a parent span is missing, a causal cycle
//! exists, or a `trace_id` diverges across hops.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::crypto::sha256;

use super::protocol::{
    fnv1a_32, now_unix_ms, push_bytes, push_opt_string, Cursor, OwnershipLedger, OwnershipTransfer,
    RpcV2Error,
};

/// 8-byte binary magic identifying unified distributed RPC recordings.
pub const RECORDING_MAGIC: &[u8; 8] = b"SLMDRP01";
/// Schema version for `SLMDRP01`.
pub const RECORDING_VERSION: u16 = 1;
/// Hard ceiling on decoded recording size (`16 MiB`).
pub const MAX_RECORDING_BYTES: usize = 16 * 1024 * 1024;
/// Hard ceiling on decoded event count.
pub const MAX_RECORDING_EVENTS: usize = 250_000;

/// Event kinds recorded across client, service, and worker processes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TraceEventKind {
    /// Outbound client invocation attempt.
    ClientCall = 1,
    /// Client scheduled a bounded retry after a safe transient fault.
    ClientRetry = 2,
    /// Client or upstream hop initiated cancellation.
    ClientCancel = 3,
    /// Server received and decoded a request frame.
    ServerRecv = 4,
    /// Deterministic handler decision whose output digest is replay-checked offline.
    HandlerDecision = 5,
    /// Durable WAL `sync_all` commit of an idempotency entry and response digest.
    WalCommit = 6,
    /// Explicit ownership transfer applied to the fencing ledger.
    OwnershipTransfer = 7,
    /// One ordered streaming RPC item emitted or received.
    StreamChunk = 8,
    /// Server transmitted a response or terminal stream frame.
    ServerSend = 9,
    /// Client received a definitive response frame.
    ClientRecv = 10,
    /// Error observed at any hop.
    Error = 11,
}

impl TraceEventKind {
    fn from_u8(v: u8) -> Result<Self, RpcV2Error> {
        match v {
            1 => Ok(Self::ClientCall),
            2 => Ok(Self::ClientRetry),
            3 => Ok(Self::ClientCancel),
            4 => Ok(Self::ServerRecv),
            5 => Ok(Self::HandlerDecision),
            6 => Ok(Self::WalCommit),
            7 => Ok(Self::OwnershipTransfer),
            8 => Ok(Self::StreamChunk),
            9 => Ok(Self::ServerSend),
            10 => Ok(Self::ClientRecv),
            11 => Ok(Self::Error),
            _ => Err(RpcV2Error::CorruptFrame("unknown TraceEventKind")),
        }
    }
}

/// One causal event captured on a single node/process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceEvent {
    /// Logical node identifier (`1` = client, `2` = service, `3` = worker, etc.).
    pub node_id: u32,
    /// OS process ID proving independent address-space execution.
    pub process_id: u32,
    /// Shared 128-bit distributed trace identifier.
    pub trace_id: u128,
    /// Span identifier for this operation hop.
    pub span_id: u64,
    /// Parent span identifier (`0` for root spans).
    pub parent_span_id: u64,
    /// Strictly increasing per-node sequence number.
    pub causal_seq: u64,
    /// Wall-clock timestamp (unix ms) at recording time.
    pub timestamp_ms: u64,
    /// Event kind.
    pub kind: TraceEventKind,
    /// RPC method name.
    pub method: String,
    /// Optional idempotency key associated with the request.
    pub idempotency_key: Option<String>,
    /// SHA-256 digest of canonical request/decision input bytes.
    pub payload_sha256: [u8; 32],
    /// SHA-256 digest of response/decision output bytes.
    pub result_digest: [u8; 32],
    /// Captured deterministic input bytes (for offline decision/transfer replay).
    pub replay_input: Vec<u8>,
    /// Short human-readable event detail.
    pub detail: String,
}

impl TraceEvent {
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.node_id.to_be_bytes());
        out.extend_from_slice(&self.process_id.to_be_bytes());
        out.extend_from_slice(&self.trace_id.to_be_bytes());
        out.extend_from_slice(&self.span_id.to_be_bytes());
        out.extend_from_slice(&self.parent_span_id.to_be_bytes());
        out.extend_from_slice(&self.causal_seq.to_be_bytes());
        out.extend_from_slice(&self.timestamp_ms.to_be_bytes());
        out.push(self.kind as u8);
        push_bytes(out, self.method.as_bytes());
        push_opt_string(out, self.idempotency_key.as_deref());
        out.extend_from_slice(&self.payload_sha256);
        out.extend_from_slice(&self.result_digest);
        push_bytes(out, &self.replay_input);
        push_bytes(out, self.detail.as_bytes());
    }

    fn decode(cur: &mut Cursor<'_>) -> Result<Self, RpcV2Error> {
        let node_id = cur.take_u32()?;
        let process_id = cur.take_u32()?;
        let trace_id = cur.take_u128()?;
        let span_id = cur.take_u64()?;
        let parent_span_id = cur.take_u64()?;
        let causal_seq = cur.take_u64()?;
        let timestamp_ms = cur.take_u64()?;
        let kind = TraceEventKind::from_u8(cur.take_u8()?)?;
        let method = cur.take_string("non-UTF8 trace method")?;
        let idempotency_key = cur.take_opt_string("non-UTF8 trace idempotency key")?;
        let payload_sha256 = cur.take_fixed::<32>()?;
        let result_digest = cur.take_fixed::<32>()?;
        let replay_input = cur.take_bytes()?.to_vec();
        let detail = cur.take_string("non-UTF8 trace detail")?;
        Ok(Self {
            node_id,
            process_id,
            trace_id,
            span_id,
            parent_span_id,
            causal_seq,
            timestamp_ms,
            kind,
            method,
            idempotency_key,
            payload_sha256,
            result_digest,
            replay_input,
            detail,
        })
    }
}

/// Trace log produced by one independent machine or OS process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeTraceLog {
    /// Logical node ID.
    pub node_id: u32,
    /// OS process ID that recorded these events.
    pub process_id: u32,
    /// True only if no events were lost or omitted.
    pub coverage_complete: bool,
    /// Count of dropped events reported by this node.
    pub dropped_events: u64,
    /// Events captured by this node in local sequence order.
    pub events: Vec<TraceEvent>,
}

impl NodeTraceLog {
    /// Encode a single-node log using the `SLMDRP01` container format.
    pub fn encode_binary(&self) -> Vec<u8> {
        UnifiedRecording {
            schema_version: RECORDING_VERSION,
            coverage_complete: self.coverage_complete,
            dropped_events: self.dropped_events,
            node_count: 1,
            events: self.events.clone(),
        }
        .encode_binary()
    }

    /// Decode a single-node log previously written by [`Self::encode_binary`].
    pub fn decode_binary(buf: &[u8]) -> Result<Self, RpcV2Error> {
        let rec = UnifiedRecording::decode_binary(buf)?;
        let (node_id, process_id) = rec
            .events
            .first()
            .map_or((0, 0), |e| (e.node_id, e.process_id));
        Ok(Self {
            node_id,
            process_id,
            coverage_complete: rec.coverage_complete,
            dropped_events: rec.dropped_events,
            events: rec.events,
        })
    }

    /// Atomically persist this node's trace log to `path`.
    pub fn save_to_file(&self, path: &Path) -> Result<(), RpcV2Error> {
        let tmp = path.with_extension("slmdrp.tmp");
        let bytes = self.encode_binary();
        fs::write(&tmp, bytes)
            .map_err(|e| RpcV2Error::InconsistentTrace(format!("write trace tmp: {e}")))?;
        fs::rename(&tmp, path)
            .map_err(|e| RpcV2Error::InconsistentTrace(format!("rename trace: {e}")))
    }

    /// Load a node trace log from `path`.
    pub fn load_from_file(path: &Path) -> Result<Self, RpcV2Error> {
        let bytes = fs::read(path)
            .map_err(|e| RpcV2Error::InconsistentTrace(format!("read trace: {e}")))?;
        Self::decode_binary(&bytes)
    }
}

/// Thread-safe trace collector attached to an RPC client or server.
#[derive(Clone, Debug)]
pub struct TraceCollector {
    node_id: u32,
    process_id: u32,
    next_seq: Arc<AtomicU64>,
    next_span: Arc<AtomicU64>,
    inner: Arc<Mutex<CollectorInner>>,
}

#[derive(Debug)]
struct CollectorInner {
    coverage_complete: bool,
    dropped_events: u64,
    events: Vec<TraceEvent>,
    max_events: usize,
}

impl TraceCollector {
    /// Create a collector bound to `node_id` using the current OS process ID.
    pub fn new(node_id: u32) -> Self {
        let pid = std::process::id();
        // Mix node_id and full 22-bit Linux PID into span IDs so processes and restarts never collide.
        let span_base = (u64::from(node_id) << 56) | (u64::from(pid & 0x00FF_FFFF) << 32) | 1;
        Self {
            node_id,
            process_id: pid,
            next_seq: Arc::new(AtomicU64::new(1)),
            next_span: Arc::new(AtomicU64::new(span_base)),
            inner: Arc::new(Mutex::new(CollectorInner {
                coverage_complete: true,
                dropped_events: 0,
                events: Vec::new(),
                max_events: MAX_RECORDING_EVENTS,
            })),
        }
    }

    /// Logical node ID of this collector.
    pub fn node_id(&self) -> u32 {
        self.node_id
    }

    /// Allocate a globally disjoint span ID for this node.
    pub fn alloc_span_id(&self) -> u64 {
        self.next_span.fetch_add(1, Ordering::Relaxed)
    }

    /// Append one event, recording `dropped_events` and clearing `coverage_complete` if full.
    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &self,
        trace_id: u128,
        span_id: u64,
        parent_span_id: u64,
        kind: TraceEventKind,
        method: &str,
        idempotency_key: Option<&str>,
        payload_sha256: [u8; 32],
        result_digest: [u8; 32],
        replay_input: Vec<u8>,
        detail: impl Into<String>,
    ) {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        if guard.events.len() >= guard.max_events {
            guard.coverage_complete = false;
            guard.dropped_events = guard.dropped_events.saturating_add(1);
            return;
        }
        guard.events.push(TraceEvent {
            node_id: self.node_id,
            process_id: self.process_id,
            trace_id,
            span_id,
            parent_span_id,
            causal_seq: seq,
            timestamp_ms: now_unix_ms(),
            kind,
            method: method.to_owned(),
            idempotency_key: idempotency_key.map(str::to_owned),
            payload_sha256,
            result_digest,
            replay_input,
            detail: detail.into(),
        });
    }

    /// Snapshot the current [`NodeTraceLog`].
    pub fn snapshot(&self) -> NodeTraceLog {
        let Ok(guard) = self.inner.lock() else {
            return NodeTraceLog {
                node_id: self.node_id,
                process_id: self.process_id,
                coverage_complete: false,
                dropped_events: 1,
                events: Vec::new(),
            };
        };
        NodeTraceLog {
            node_id: self.node_id,
            process_id: self.process_id,
            coverage_complete: guard.coverage_complete,
            dropped_events: guard.dropped_events,
            events: guard.events.clone(),
        }
    }

    /// Persist this collector's current snapshot atomically to `path`.
    pub fn save_to_file(&self, path: &Path) -> Result<(), RpcV2Error> {
        self.snapshot().save_to_file(path)
    }
}

/// Single unified recording spanning all participating machines/processes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnifiedRecording {
    /// Archive schema version (`SLMDRP01` = `1`).
    pub schema_version: u16,
    /// True only if every contributing node reported complete coverage.
    pub coverage_complete: bool,
    /// Total dropped events across all contributing nodes.
    pub dropped_events: u64,
    /// Distinct node count represented in this recording.
    pub node_count: u32,
    /// Causally ordered events across all nodes.
    pub events: Vec<TraceEvent>,
}

impl UnifiedRecording {
    /// Merge multiple per-node trace logs into one causally ordered recording.
    ///
    /// Incomplete logs, dropped events, or causal cycles are preserved faithfully so
    /// [`verify_and_replay_offline`] fails closed with [`ReplayVerdict::Inconclusive`].
    pub fn merge(logs: &[NodeTraceLog]) -> Self {
        let mut coverage_complete = !logs.is_empty();
        let mut dropped_events = 0u64;
        let mut nodes = BTreeSet::new();
        let mut all = Vec::new();
        for log in logs {
            nodes.insert(log.node_id);
            coverage_complete &= log.coverage_complete;
            dropped_events = dropped_events.saturating_add(log.dropped_events);
            all.extend(log.events.iter().cloned());
        }
        let ordered = causal_order_events(all);
        Self {
            schema_version: RECORDING_VERSION,
            coverage_complete,
            dropped_events,
            node_count: u32::try_from(nodes.len()).unwrap_or(u32::MAX),
            events: ordered,
        }
    }

    /// Encode as a checksummed `SLMDRP01` binary archive.
    pub fn encode_binary(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(32 + self.events.len() * 128);
        body.extend_from_slice(&self.schema_version.to_be_bytes());
        body.push(u8::from(self.coverage_complete));
        body.extend_from_slice(&self.dropped_events.to_be_bytes());
        body.extend_from_slice(&self.node_count.to_be_bytes());
        let count = u32::try_from(self.events.len()).unwrap_or(u32::MAX);
        body.extend_from_slice(&count.to_be_bytes());
        for ev in &self.events {
            ev.encode(&mut body);
        }
        let mut out = Vec::with_capacity(16 + body.len());
        out.extend_from_slice(RECORDING_MAGIC);
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&fnv1a_32(&body).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// Decode a `SLMDRP01` archive, checking magic, version, CRC, bounds, and trailing bytes.
    pub fn decode_binary(buf: &[u8]) -> Result<Self, RpcV2Error> {
        if buf.len() > MAX_RECORDING_BYTES {
            return Err(RpcV2Error::CorruptFrame("SLMDRP01 exceeds MAX_RECORDING_BYTES"));
        }
        let mut cur = Cursor::new(buf);
        let magic = cur.take_fixed::<8>()?;
        if &magic != RECORDING_MAGIC {
            return Err(RpcV2Error::CorruptFrame("bad SLMDRP01 magic"));
        }
        let body_len = cur.take_u32()? as usize;
        let expected_crc = cur.take_u32()?;
        let body = cur.take_exact(body_len)?;
        cur.finish("trailing bytes in SLMDRP01 archive")?;
        if fnv1a_32(body) != expected_crc {
            return Err(RpcV2Error::CorruptFrame("SLMDRP01 checksum mismatch"));
        }
        let mut bcur = Cursor::new(body);
        let schema_version = bcur.take_u16()?;
        if schema_version != RECORDING_VERSION {
            return Err(RpcV2Error::CorruptFrame("unsupported SLMDRP01 version"));
        }
        let coverage_complete = match bcur.take_u8()? {
            0 => false,
            1 => true,
            _ => return Err(RpcV2Error::CorruptFrame("invalid SLMDRP01 coverage flag")),
        };
        let dropped_events = bcur.take_u64()?;
        let node_count = bcur.take_u32()?;
        let count = bcur.take_u32()? as usize;
        if count > MAX_RECORDING_EVENTS || count > bcur.remaining() / 120 {
            return Err(RpcV2Error::CorruptFrame("SLMDRP01 event count out of bounds"));
        }
        let mut events = Vec::with_capacity(count);
        for _ in 0..count {
            events.push(TraceEvent::decode(&mut bcur)?);
        }
        bcur.finish("trailing bytes in SLMDRP01 body")?;
        Ok(Self {
            schema_version,
            coverage_complete,
            dropped_events,
            node_count,
            events,
        })
    }

    /// Render a compact JSON summary suitable for evidence logs.
    pub fn encode_json_summary(&self) -> String {
        let traces: BTreeSet<u128> = self.events.iter().map(|e| e.trace_id).collect();
        let pids: BTreeSet<u32> = self.events.iter().map(|e| e.process_id).collect();
        format!(
            "{{\"magic\":\"SLMDRP01\",\"version\":{},\"coverage_complete\":{},\"dropped_events\":{},\"node_count\":{},\"distinct_pids\":{},\"trace_count\":{},\"event_count\":{}}}",
            self.schema_version,
            self.coverage_complete,
            self.dropped_events,
            self.node_count,
            pids.len(),
            traces.len(),
            self.events.len(),
        )
    }
}

/// Verdict returned by [`verify_and_replay_offline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayVerdict {
    /// Complete causal trace verified and every recorded decision replayed byte-for-byte.
    ExactMatch {
        /// Number of events checked.
        events_replayed: usize,
        /// Number of unique spans verified.
        spans_verified: usize,
        /// Number of unique distributed traces verified.
        traces_verified: usize,
    },
    /// Offline oracle produced a different digest than recorded.
    Diverged {
        /// Index of the diverging event in the unified recording.
        event_index: usize,
        /// Hex prefix of the recorded digest.
        expected: String,
        /// Hex prefix of the replayed digest.
        observed: String,
    },
    /// Recording cannot justify a pass or fail verdict (fail-closed).
    Inconclusive {
        /// Specific integrity or completeness defect found.
        reason: String,
    },
}

/// Verify cross-machine causality, completeness, durability, ownership transitions, and
/// deterministically replay every captured `HandlerDecision` offline (zero network I/O).
pub fn verify_and_replay_offline(
    recording: &UnifiedRecording,
    oracle: impl Fn(&TraceEvent) -> Option<[u8; 32]>,
) -> ReplayVerdict {
    if !recording.coverage_complete {
        return ReplayVerdict::Inconclusive {
            reason: "recording coverage is incomplete".into(),
        };
    }
    if recording.dropped_events > 0 {
        return ReplayVerdict::Inconclusive {
            reason: format!("recording dropped {} events", recording.dropped_events),
        };
    }
    if recording.events.is_empty() {
        return ReplayVerdict::Inconclusive {
            reason: "recording contains zero events".into(),
        };
    }

    // 1. Validate unique `(node_id, causal_seq)` and span -> trace_id consistency.
    let mut seen_node_seq: BTreeSet<(u32, u64)> = BTreeSet::new();
    let mut span_trace: BTreeMap<u64, u128> = BTreeMap::new();
    let mut traces: BTreeSet<u128> = BTreeSet::new();
    for ev in &recording.events {
        if !seen_node_seq.insert((ev.node_id, ev.causal_seq)) {
            return ReplayVerdict::Inconclusive {
                reason: format!(
                    "duplicate (node_id={}, causal_seq={})",
                    ev.node_id, ev.causal_seq
                ),
            };
        }
        if ev.span_id == 0 {
            return ReplayVerdict::Inconclusive {
                reason: format!("event at node {} has zero span_id", ev.node_id),
            };
        }
        if let Some(&prev_trace) = span_trace.get(&ev.span_id) {
            if prev_trace != ev.trace_id {
                return ReplayVerdict::Inconclusive {
                    reason: format!("span {} changed trace_id across events", ev.span_id),
                };
            }
        } else {
            span_trace.insert(ev.span_id, ev.trace_id);
        }
        traces.insert(ev.trace_id);
    }

    // 2. Check every non-root `parent_span_id` exists, is consistent per `span_id`,
    //    shares `trace_id`, and forms a DAG.
    let mut span_parent: BTreeMap<u64, u64> = BTreeMap::new();
    let mut child_recv_by_parent: BTreeSet<u64> = BTreeSet::new();
    let mut client_recv_spans: BTreeSet<u64> = BTreeSet::new();
    let mut server_send_digests_by_parent: BTreeMap<u64, BTreeSet<[u8; 32]>> = BTreeMap::new();
    let mut handler_decision_spans: BTreeSet<u64> = BTreeSet::new();
    let mut call_spans: BTreeSet<u64> = BTreeSet::new();
    let mut error_spans: BTreeSet<u64> = BTreeSet::new();
    for ev in &recording.events {
        match span_parent.get(&ev.span_id).copied() {
            Some(prev) if prev != ev.parent_span_id => {
                return ReplayVerdict::Inconclusive {
                    reason: format!(
                        "conflicting parent_span_id for span {}: {prev} vs {}",
                        ev.span_id, ev.parent_span_id
                    ),
                };
            }
            None => {
                span_parent.insert(ev.span_id, ev.parent_span_id);
            }
            _ => {}
        }
        if ev.parent_span_id != 0 {
            let Some(&parent_trace) = span_trace.get(&ev.parent_span_id) else {
                return ReplayVerdict::Inconclusive {
                    reason: format!(
                        "orphan span {}: missing parent_span_id {}",
                        ev.span_id, ev.parent_span_id
                    ),
                };
            };
            if parent_trace != ev.trace_id {
                return ReplayVerdict::Inconclusive {
                    reason: format!(
                        "span {} trace_id mismatches parent span {}",
                        ev.span_id, ev.parent_span_id
                    ),
                };
            }
            if ev.parent_span_id == ev.span_id {
                return ReplayVerdict::Inconclusive {
                    reason: format!("self-referential span cycle on {}", ev.span_id),
                };
            }
        }
        match ev.kind {
            TraceEventKind::ClientCall | TraceEventKind::ClientRetry => {
                call_spans.insert(ev.span_id);
            }
            TraceEventKind::ServerRecv => {
                if ev.parent_span_id != 0 {
                    child_recv_by_parent.insert(ev.parent_span_id);
                }
            }
            TraceEventKind::HandlerDecision => {
                handler_decision_spans.insert(ev.span_id);
            }
            TraceEventKind::ServerSend => {
                if ev.parent_span_id != 0 {
                    server_send_digests_by_parent
                        .entry(ev.parent_span_id)
                        .or_default()
                        .insert(ev.result_digest);
                }
            }
            TraceEventKind::ClientRecv => {
                client_recv_spans.insert(ev.span_id);
            }
            TraceEventKind::Error => {
                error_spans.insert(ev.span_id);
            }
            _ => {}
        }
    }
    let non_root_parents: BTreeMap<u64, u64> = span_parent
        .iter()
        .filter_map(|(&s, &p)| if p != 0 { Some((s, p)) } else { None })
        .collect();
    if has_span_cycle(&non_root_parents) {
        return ReplayVerdict::Inconclusive {
            reason: "causal cycle detected in span parent links".into(),
        };
    }
    // Every outbound call that completed with ClientRecv (or wasn't terminated by Error)
    // must have a matching downstream ServerRecv span so dropped leaf-node logs fail closed.
    for &span in &call_spans {
        let has_downstream = child_recv_by_parent.contains(&span);
        if !has_downstream && (client_recv_spans.contains(&span) || !error_spans.contains(&span)) {
            return ReplayVerdict::Inconclusive {
                reason: format!("missing downstream ServerRecv for caller span {span}"),
            };
        }
    }

    // 3. Replay decisions, durability checks, reply-digest links, and ownership transfers.
    let mut ledger = OwnershipLedger::new();
    let mut committed_keys: BTreeMap<String, [u8; 32]> = BTreeMap::new();
    for (idx, ev) in recording.events.iter().enumerate() {
        match ev.kind {
            TraceEventKind::WalCommit => {
                if let Some(key) = &ev.idempotency_key {
                    if let Some(prev) = committed_keys.get(key) {
                        if prev != &ev.result_digest {
                            return ReplayVerdict::Diverged {
                                event_index: idx,
                                expected: hex8(prev),
                                observed: hex8(&ev.result_digest),
                            };
                        }
                    } else {
                        committed_keys.insert(key.clone(), ev.result_digest);
                    }
                    if ev.detail == "committed" && !handler_decision_spans.contains(&ev.span_id) {
                        return ReplayVerdict::Inconclusive {
                            reason: format!(
                                "WalCommit for key `{key}` lacks HandlerDecision in span {}",
                                ev.span_id
                            ),
                        };
                    }
                }
            }
            TraceEventKind::ServerSend => {
                if let Some(key) = &ev.idempotency_key {
                    if ev.detail == "committed" || ev.detail == "replayed" {
                        if ev.detail == "committed" && !handler_decision_spans.contains(&ev.span_id)
                        {
                            return ReplayVerdict::Inconclusive {
                                reason: format!(
                                    "ServerSend commit for key `{key}` lacks HandlerDecision in span {}",
                                    ev.span_id
                                ),
                            };
                        }
                        match committed_keys.get(key) {
                            Some(digest) if digest == &ev.result_digest => {}
                            Some(digest) => {
                                return ReplayVerdict::Diverged {
                                    event_index: idx,
                                    expected: hex8(digest),
                                    observed: hex8(&ev.result_digest),
                                };
                            }
                            None => {
                                return ReplayVerdict::Inconclusive {
                                    reason: format!(
                                        "acknowledged write for key `{key}` lacks prior WalCommit"
                                    ),
                                };
                            }
                        }
                    }
                }
            }
            TraceEventKind::ClientRecv => {
                match server_send_digests_by_parent.get(&ev.span_id) {
                    Some(digests) if digests.contains(&ev.result_digest) => {}
                    Some(_) => {
                        return ReplayVerdict::Diverged {
                            event_index: idx,
                            expected: "matching ServerSend result_digest".into(),
                            observed: hex8(&ev.result_digest),
                        };
                    }
                    None => {
                        return ReplayVerdict::Inconclusive {
                            reason: format!(
                                "ClientRecv on span {} lacks matching downstream ServerSend",
                                ev.span_id
                            ),
                        };
                    }
                }
            }
            TraceEventKind::OwnershipTransfer => {
                if ev.replay_input.is_empty() {
                    return ReplayVerdict::Inconclusive {
                        reason: format!(
                            "empty OwnershipTransfer replay_input at index {idx}"
                        ),
                    };
                }
                if sha256(&ev.replay_input) != ev.result_digest {
                    return ReplayVerdict::Diverged {
                        event_index: idx,
                        expected: hex8(&sha256(&ev.replay_input)),
                        observed: hex8(&ev.result_digest),
                    };
                }
                let tx = match OwnershipTransfer::decode(&ev.replay_input) {
                    Ok(tx) => tx,
                    Err(e) => {
                        return ReplayVerdict::Inconclusive {
                            reason: format!("corrupt OwnershipTransfer replay payload: {e}"),
                        };
                    }
                };
                if let Err(e) = ledger.apply_transfer(&tx, ev.timestamp_ms.saturating_sub(1)) {
                    return ReplayVerdict::Diverged {
                        event_index: idx,
                        expected: "valid ownership transfer".into(),
                        observed: e.to_string(),
                    };
                }
            }
            TraceEventKind::HandlerDecision => {
                let Some(observed) = oracle(ev) else {
                    return ReplayVerdict::Inconclusive {
                        reason: format!(
                            "missing offline oracle for HandlerDecision `{}` at index {idx}",
                            ev.method
                        ),
                    };
                };
                if observed != ev.result_digest {
                    return ReplayVerdict::Diverged {
                        event_index: idx,
                        expected: hex8(&ev.result_digest),
                        observed: hex8(&observed),
                    };
                }
            }
            _ => {}
        }
    }
    ReplayVerdict::ExactMatch {
        events_replayed: recording.events.len(),
        spans_verified: span_trace.len(),
        traces_verified: traces.len(),
    }
}

fn causal_order_events(events: Vec<TraceEvent>) -> Vec<TraceEvent> {
    let n = events.len();
    if n <= 1 {
        return events;
    }
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];

    // Intra-node causal ordering by `causal_seq`.
    let mut by_node: BTreeMap<u32, Vec<(u64, usize)>> = BTreeMap::new();
    let mut span_first_recv: BTreeMap<u64, usize> = BTreeMap::new();
    let mut span_calls: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for (idx, ev) in events.iter().enumerate() {
        by_node.entry(ev.node_id).or_default().push((ev.causal_seq, idx));
        match ev.kind {
            TraceEventKind::ClientCall | TraceEventKind::ClientRetry => {
                span_calls.entry(ev.span_id).or_default().push(idx);
            }
            TraceEventKind::ServerRecv => {
                span_first_recv.entry(ev.span_id).or_insert(idx);
            }
            _ => {}
        }
    }
    for list in by_node.values_mut() {
        list.sort_unstable();
        for pair in list.windows(2) {
            let u = pair[0].1;
            let v = pair[1].1;
            adj[u].push(v);
            indeg[v] += 1;
        }
    }
    // Cross-node causal ordering: ClientCall -> ServerRecv, parent span -> child ServerRecv.
    for (idx, ev) in events.iter().enumerate() {
        if ev.kind == TraceEventKind::ServerRecv {
            if let Some(callers) = span_calls.get(&ev.span_id) {
                for &u in callers {
                    if u != idx {
                        adj[u].push(idx);
                        indeg[idx] += 1;
                    }
                }
            }
            if ev.parent_span_id != 0 {
                if let Some(&parent_recv) = span_first_recv.get(&ev.parent_span_id) {
                    if parent_recv != idx {
                        adj[parent_recv].push(idx);
                        indeg[idx] += 1;
                    }
                }
            }
        }
    }

    let mut heap: BinaryHeap<Reverse<(u64, u32, u64, usize)>> = BinaryHeap::new();
    for (idx, &deg) in indeg.iter().enumerate() {
        if deg == 0 {
            let e = &events[idx];
            heap.push(Reverse((e.timestamp_ms, e.node_id, e.causal_seq, idx)));
        }
    }
    let mut order = Vec::with_capacity(n);
    while let Some(Reverse((_, _, _, u))) = heap.pop() {
        order.push(u);
        for &v in &adj[u] {
            indeg[v] -= 1;
            if indeg[v] == 0 {
                let e = &events[v];
                heap.push(Reverse((e.timestamp_ms, e.node_id, e.causal_seq, v)));
            }
        }
    }
    // Preserve any cyclic leftovers deterministically so `verify_and_replay_offline` catches them.
    if order.len() < n {
        let in_order: BTreeSet<usize> = order.iter().copied().collect();
        let mut rest: Vec<usize> = (0..n).filter(|i| !in_order.contains(i)).collect();
        rest.sort_by_key(|&i| (events[i].node_id, events[i].causal_seq));
        order.extend(rest);
    }
    let mut slots: Vec<Option<TraceEvent>> = events.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|i| slots[i].take())
        .collect()
}

fn has_span_cycle(parent_map: &BTreeMap<u64, u64>) -> bool {
    for &start in parent_map.keys() {
        let mut seen = BTreeSet::new();
        let mut cur = start;
        while let Some(&parent) = parent_map.get(&cur) {
            if !seen.insert(cur) {
                return true;
            }
            cur = parent;
        }
    }
    false
}

fn hex8(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(16);
    for &b in &digest[..8] {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s
}
