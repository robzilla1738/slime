//! Durable deduplication store, TCP RPC server/client, streaming RPC,
//! bounded idempotency-gated retries, and one-line local/remote provider selection.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::admission::{AdmissionBudget, TransportKind};
use crate::crypto::sha256;

use super::protocol::{
    check_schema_compat, decode_cancel_body, encode_cancel_body, fnv1a_32, now_unix_ms,
    push_bytes, read_frame_poll, write_frame, CancellationToken, Cursor, Deadline, FrameKind,
    FramePoll, IdempotencyClass, LinkStage, OwnershipLedger, OwnershipTransfer, RpcV2Error,
    RpcV2Request, RpcV2Response, SchemaVersion, StreamFrame, TraceContext, VersionedMessage,
};
use super::recording::{TraceCollector, TraceEventKind};

const DEDUP_SNAP_MAGIC: &[u8; 8] = b"SIDX0001";
const DEDUP_WAL_MAGIC: &[u8; 4] = b"SDWL";

/// Outcome of checking an idempotency key against [`IdempotencyStore`].
pub enum DedupLookup {
    /// Key has not been committed inside the retention window; caller holds exclusive execution.
    Execute(PendingDedupGuard),
    /// Identical payload already committed inside the retention window; return cached response.
    Replay(Vec<u8>),
    /// Same key was committed with a different payload hash.
    Conflict,
    /// Key expired or predates the store's compaction cutoff (never silently re-executed).
    Expired,
}

/// Exclusive in-flight reservation ensuring concurrent duplicate calls never execute twice.
pub struct PendingDedupGuard {
    store: Arc<IdempotencyStore>,
    key: String,
    payload_sha256: [u8; 32],
    finished: bool,
}

impl Drop for PendingDedupGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.store.abort_pending(&self.key);
        }
    }
}

#[derive(Clone, Debug)]
struct DedupEntry {
    payload_sha256: [u8; 32],
    committed_at_ms: u64,
    response_bytes: Vec<u8>,
}

struct DedupInner {
    entries: BTreeMap<String, DedupEntry>,
    pending: BTreeSet<String>,
    compacted_cutoff_ms: u64,
    wal_file: File,
}

/// Crash-safe WAL-backed idempotency store with an explicit retention window.
///
/// Crash specification:
/// - Crash before `sync_all` completes: the durable WAL contains no record of the key;
///   a retry after restart executes fresh and commits at most once.
/// - Crash after `sync_all` completes and before the TCP reply reaches the caller:
///   the durable WAL contains the key and exact encoded response; a retry after restart
///   returns [`DedupLookup::Replay`] with zero duplicate stored effect.
/// - Partial/torn trailing WAL bytes are truncated on recovery while keeping every prior
///   `sync_all`-committed entry intact.
/// - No promise is made beyond `retention_window_ms` or `max_entries`: expired or
///   pre-cutoff keys return [`DedupLookup::Expired`] rather than silently re-executing.
pub struct IdempotencyStore {
    dir: PathBuf,
    retention_window_ms: u64,
    max_entries: usize,
    inner: Mutex<DedupInner>,
    cv: Condvar,
}

impl IdempotencyStore {
    /// Open or recover a durable idempotency store in `dir`.
    pub fn open(
        dir: impl Into<PathBuf>,
        retention_window_ms: u64,
        max_entries: usize,
    ) -> Result<Arc<Self>, RpcV2Error> {
        let dir = dir.into();
        fs::create_dir_all(&dir).map_err(|e| RpcV2Error::Protocol(format!("mkdir dedup: {e}")))?;
        let snap_path = dir.join("dedup.snap");
        let wal_path = dir.join("dedup.wal");

        let (mut entries, compacted_cutoff_ms) = if snap_path.exists() {
            let bytes = fs::read(&snap_path)
                .map_err(|e| RpcV2Error::Protocol(format!("read dedup.snap: {e}")))?;
            decode_dedup_snap(&bytes)?
        } else {
            (BTreeMap::new(), 0u64)
        };

        let mut wal_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&wal_path)
            .map_err(|e| RpcV2Error::Protocol(format!("open dedup.wal: {e}")))?;
        let valid_end = recover_dedup_wal(&mut wal_file, &mut entries)?;
        let actual_len = wal_file
            .metadata()
            .map_err(|e| RpcV2Error::Protocol(format!("stat dedup.wal: {e}")))?
            .len();
        if valid_end < actual_len {
            wal_file
                .set_len(valid_end)
                .map_err(|e| RpcV2Error::Protocol(format!("truncate torn dedup.wal: {e}")))?;
            wal_file
                .sync_all()
                .map_err(|e| RpcV2Error::Protocol(format!("sync truncated dedup.wal: {e}")))?;
        }
        wal_file
            .seek(SeekFrom::End(0))
            .map_err(|e| RpcV2Error::Protocol(format!("seek dedup.wal: {e}")))?;
        sync_dir(&dir);

        Ok(Arc::new(Self {
            dir,
            retention_window_ms,
            max_entries: max_entries.max(1),
            inner: Mutex::new(DedupInner {
                entries,
                pending: BTreeSet::new(),
                compacted_cutoff_ms,
                wal_file,
            }),
            cv: Condvar::new(),
        }))
    }

    /// Look up `key` or reserve exclusive execution, waiting for any concurrent identical call.
    pub fn begin(
        self: &Arc<Self>,
        key: &str,
        payload_sha256: [u8; 32],
        client_created_ms: u64,
        now_ms: u64,
    ) -> Result<DedupLookup, RpcV2Error> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| RpcV2Error::Protocol("idempotency store mutex poisoned".into()))?;
        while guard.pending.contains(key) {
            guard = self
                .cv
                .wait(guard)
                .map_err(|_| RpcV2Error::Protocol("idempotency store condvar poisoned".into()))?;
        }
        if let Some(entry) = guard.entries.get(key) {
            if now_ms >= entry.committed_at_ms.saturating_add(self.retention_window_ms) {
                return Ok(DedupLookup::Expired);
            }
            if entry.payload_sha256 == payload_sha256 {
                return Ok(DedupLookup::Replay(entry.response_bytes.clone()));
            }
            return Ok(DedupLookup::Conflict);
        }
        if guard.compacted_cutoff_ms > 0 && client_created_ms < guard.compacted_cutoff_ms {
            return Ok(DedupLookup::Expired);
        }
        guard.pending.insert(key.to_owned());
        Ok(DedupLookup::Execute(PendingDedupGuard {
            store: Arc::clone(self),
            key: key.to_owned(),
            payload_sha256,
            finished: false,
        }))
    }

    /// Durably commit `response_bytes` for `guard` (`write` + `sync_all`), waking waiting retries.
    pub fn commit(
        &self,
        mut guard: PendingDedupGuard,
        response_bytes: Vec<u8>,
        now_ms: u64,
    ) -> Result<(), RpcV2Error> {
        let key = guard.key.clone();
        let payload_sha256 = guard.payload_sha256;
        let frame = encode_dedup_wal_frame(&key, &payload_sha256, now_ms, &response_bytes);
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| RpcV2Error::Protocol("idempotency store mutex poisoned".into()))?;
        let start_len = inner.wal_file.stream_position().ok();
        let write_res = inner
            .wal_file
            .write_all(&frame)
            .and_then(|()| inner.wal_file.sync_all());
        if let Err(e) = write_res {
            if let Some(len) = start_len {
                let _ = inner.wal_file.set_len(len);
                let _ = inner.wal_file.seek(SeekFrom::End(0));
            }
            return Err(RpcV2Error::Protocol(format!("write/sync dedup.wal: {e}")));
        }
        inner.entries.insert(
            key.clone(),
            DedupEntry {
                payload_sha256,
                committed_at_ms: now_ms,
                response_bytes,
            },
        );
        inner.pending.remove(&key);
        guard.finished = true;
        self.cv.notify_all();
        Ok(())
    }

    /// Prune expired entries (and overflow past `max_entries`) and compact atomically.
    pub fn compact(&self, now_ms: u64) -> Result<usize, RpcV2Error> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| RpcV2Error::Protocol("idempotency store mutex poisoned".into()))?;
        let mut removed = 0usize;
        let retention = self.retention_window_ms;
        let mut cutoff = inner.compacted_cutoff_ms;
        inner.entries.retain(|_, entry| {
            if now_ms >= entry.committed_at_ms.saturating_add(retention) {
                cutoff = cutoff.max(entry.committed_at_ms.saturating_add(1));
                removed += 1;
                false
            } else {
                true
            }
        });
        while inner.entries.len() > self.max_entries {
            let Some(oldest_key) = inner
                .entries
                .iter()
                .min_by_key(|(_, e)| e.committed_at_ms)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(evicted) = inner.entries.remove(&oldest_key) {
                cutoff = cutoff.max(evicted.committed_at_ms.saturating_add(1));
                removed += 1;
            }
        }
        inner.compacted_cutoff_ms = cutoff;
        let snap_bytes = encode_dedup_snap(&inner.entries, cutoff);
        let tmp_snap = self.dir.join("dedup.snap.tmp");
        let final_snap = self.dir.join("dedup.snap");
        let mut f = File::create(&tmp_snap)
            .map_err(|e| RpcV2Error::Protocol(format!("create dedup.snap.tmp: {e}")))?;
        f.write_all(&snap_bytes)
            .map_err(|e| RpcV2Error::Protocol(format!("write dedup.snap.tmp: {e}")))?;
        f.sync_all()
            .map_err(|e| RpcV2Error::Protocol(format!("sync dedup.snap.tmp: {e}")))?;
        drop(f);
        fs::rename(&tmp_snap, &final_snap)
            .map_err(|e| RpcV2Error::Protocol(format!("rename dedup.snap: {e}")))?;
        inner
            .wal_file
            .set_len(0)
            .map_err(|e| RpcV2Error::Protocol(format!("truncate dedup.wal: {e}")))?;
        inner
            .wal_file
            .seek(SeekFrom::Start(0))
            .map_err(|e| RpcV2Error::Protocol(format!("seek dedup.wal: {e}")))?;
        inner
            .wal_file
            .sync_all()
            .map_err(|e| RpcV2Error::Protocol(format!("sync dedup.wal: {e}")))?;
        sync_dir(&self.dir);
        Ok(removed)
    }

    /// Number of currently retained committed idempotency entries.
    pub fn len(&self) -> usize {
        self.inner.lock().map_or(0, |g| g.entries.len())
    }

    /// True if no entries are currently retained.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn abort_pending(&self, key: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.pending.remove(key);
            self.cv.notify_all();
        }
    }
}

fn encode_dedup_wal_frame(
    key: &str,
    payload_sha256: &[u8; 32],
    committed_at_ms: u64,
    response_bytes: &[u8],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(48 + key.len() + response_bytes.len());
    push_bytes(&mut body, key.as_bytes());
    body.extend_from_slice(payload_sha256);
    body.extend_from_slice(&committed_at_ms.to_be_bytes());
    push_bytes(&mut body, response_bytes);
    let mut out = Vec::with_capacity(12 + body.len());
    out.extend_from_slice(DEDUP_WAL_MAGIC);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&fnv1a_32(&body).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn recover_dedup_wal(
    file: &mut File,
    entries: &mut BTreeMap<String, DedupEntry>,
) -> Result<u64, RpcV2Error> {
    let mut data = Vec::new();
    file.seek(SeekFrom::Start(0))
        .map_err(|e| RpcV2Error::Protocol(format!("seek dedup.wal: {e}")))?;
    file.read_to_end(&mut data)
        .map_err(|e| RpcV2Error::Protocol(format!("read dedup.wal: {e}")))?;
    let mut pos = 0usize;
    while pos + 12 <= data.len() {
        if &data[pos..pos + 4] != DEDUP_WAL_MAGIC {
            break;
        }
        let len = u32::from_be_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
            as usize;
        let expected_crc =
            u32::from_be_bytes([data[pos + 8], data[pos + 9], data[pos + 10], data[pos + 11]]);
        let Some(end) = pos.checked_add(12).and_then(|s| s.checked_add(len)) else {
            break;
        };
        if end > data.len() {
            // Torn trailing write from process crash: stop at last durable frame.
            break;
        }
        let body = &data[pos + 12..end];
        if fnv1a_32(body) != expected_crc {
            break;
        }
        let mut cur = Cursor::new(body);
        let Ok(key) = cur.take_string("non-UTF8 wal key") else {
            break;
        };
        let Ok(payload_sha256) = cur.take_fixed::<32>() else {
            break;
        };
        let Ok(committed_at_ms) = cur.take_u64() else {
            break;
        };
        let Ok(response_bytes) = cur.take_bytes() else {
            break;
        };
        if cur.finish("trailing wal bytes").is_err() {
            break;
        }
        entries.insert(
            key,
            DedupEntry {
                payload_sha256,
                committed_at_ms,
                response_bytes: response_bytes.to_vec(),
            },
        );
        pos = end;
    }
    Ok(pos as u64)
}

fn encode_dedup_snap(entries: &BTreeMap<String, DedupEntry>, cutoff_ms: u64) -> Vec<u8> {
    let mut body = Vec::with_capacity(12 + entries.len() * 64);
    body.extend_from_slice(&cutoff_ms.to_be_bytes());
    let count = u32::try_from(entries.len()).unwrap_or(u32::MAX);
    body.extend_from_slice(&count.to_be_bytes());
    for (key, entry) in entries {
        push_bytes(&mut body, key.as_bytes());
        body.extend_from_slice(&entry.payload_sha256);
        body.extend_from_slice(&entry.committed_at_ms.to_be_bytes());
        push_bytes(&mut body, &entry.response_bytes);
    }
    let mut out = Vec::with_capacity(16 + body.len());
    out.extend_from_slice(DEDUP_SNAP_MAGIC);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&fnv1a_32(&body).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn decode_dedup_snap(buf: &[u8]) -> Result<(BTreeMap<String, DedupEntry>, u64), RpcV2Error> {
    let mut cur = Cursor::new(buf);
    let magic = cur.take_fixed::<8>()?;
    if &magic != DEDUP_SNAP_MAGIC {
        return Err(RpcV2Error::CorruptFrame("bad dedup.snap magic"));
    }
    let len = cur.take_u32()? as usize;
    let expected_crc = cur.take_u32()?;
    let body = cur.take_exact(len)?;
    cur.finish("trailing bytes in dedup.snap")?;
    if fnv1a_32(body) != expected_crc {
        return Err(RpcV2Error::CorruptFrame("dedup.snap checksum mismatch"));
    }
    let mut bcur = Cursor::new(body);
    let cutoff_ms = bcur.take_u64()?;
    let count = bcur.take_u32()? as usize;
    if count > bcur.remaining() / 48 {
        return Err(RpcV2Error::CorruptFrame("dedup.snap count overflow"));
    }
    let mut entries = BTreeMap::new();
    for _ in 0..count {
        let key = bcur.take_string("non-UTF8 dedup key")?;
        let payload_sha256 = bcur.take_fixed::<32>()?;
        let committed_at_ms = bcur.take_u64()?;
        let response_bytes = bcur.take_bytes()?.to_vec();
        entries.insert(
            key,
            DedupEntry {
                payload_sha256,
                committed_at_ms,
                response_bytes,
            },
        );
    }
    bcur.finish("trailing bytes in dedup.snap body")?;
    Ok((entries, cutoff_ms))
}

fn sync_dir(dir: &Path) {
    if let Ok(f) = File::open(dir) {
        let _ = f.sync_all();
    }
}

/// Optional deterministic decision metadata attached by a handler for offline trace replay.
#[derive(Clone, Debug)]
pub struct HandlerDecisionMeta {
    /// Captured input bytes fed to the offline decision oracle.
    pub replay_input: Vec<u8>,
    /// Canonical SHA-256 digest of the decision result.
    pub result_digest: [u8; 32],
    /// Short label for the decision record.
    pub detail: String,
}

/// Output produced by a unary RPC handler.
#[derive(Clone, Debug)]
pub struct HandlerOutput {
    /// Response TLV message (at server schema version or preserved unknown fields).
    pub message: VersionedMessage,
    /// Optional replayable decision evidence logged into the node's [`TraceCollector`].
    pub decision: Option<HandlerDecisionMeta>,
}

impl HandlerOutput {
    /// Wrap a plain response message without extra decision metadata.
    pub fn plain(message: VersionedMessage) -> Self {
        Self {
            message,
            decision: None,
        }
    }
}

/// Context passed into unary and streaming RPC handlers.
pub struct CallContext<'a> {
    /// Propagated trace context (already forked as a child span for this server).
    pub trace: TraceContext,
    /// Propagated absolute deadline.
    pub deadline: Deadline,
    /// Cooperative cancellation token triggered by client `Cancel` frames or deadline expiry.
    pub cancel: CancellationToken,
    /// Optional ownership transfer validated by the server ledger before entering the handler.
    pub ownership: Option<&'a OwnershipTransfer>,
    /// Optional idempotency key carried on the request.
    pub idempotency_key: Option<&'a str>,
}

/// Unary handler callback signature.
pub type UnaryHandler = Arc<
    dyn Fn(&CallContext<'_>, &VersionedMessage) -> Result<HandlerOutput, RpcV2Error> + Send + Sync,
>;

/// Streaming handler callback emitting ordered [`VersionedMessage`] items into `emit`.
pub type StreamHandler = Arc<
    dyn Fn(
            &CallContext<'_>,
            &VersionedMessage,
            &mut dyn FnMut(VersionedMessage) -> Result<(), RpcV2Error>,
        ) -> Result<(), RpcV2Error>
        + Send
        + Sync,
>;

/// Server-side `SRP2` capability dispatcher shared between local in-process calls and TCP.
pub struct RpcV2Server {
    schema_version: SchemaVersion,
    supported_required_features: u32,
    max_in_flight: usize,
    in_flight: AtomicU64,
    unary_handlers: BTreeMap<String, UnaryHandler>,
    stream_handlers: BTreeMap<String, StreamHandler>,
    dedup: Option<Arc<IdempotencyStore>>,
    ownership_ledger: Option<Arc<Mutex<OwnershipLedger>>>,
    ownership_snapshot_path: Option<PathBuf>,
    trace: Option<TraceCollector>,
}

impl RpcV2Server {
    /// Create a server speaking `schema_version`.
    pub fn new(schema_version: SchemaVersion) -> Self {
        Self {
            schema_version,
            supported_required_features: 0,
            max_in_flight: 128,
            in_flight: AtomicU64::new(0),
            unary_handlers: BTreeMap::new(),
            stream_handlers: BTreeMap::new(),
            dedup: None,
            ownership_ledger: None,
            ownership_snapshot_path: None,
            trace: None,
        }
    }

    /// Declare supported mandatory feature-flag bits (`FEATURE_REQUIRED_MASK`).
    pub fn with_required_features(mut self, mask: u32) -> Self {
        self.supported_required_features = mask;
        self
    }

    /// Set concurrency limit; excess requests immediately return [`RpcV2Error::Overloaded`].
    pub fn with_max_in_flight(mut self, limit: usize) -> Self {
        self.max_in_flight = limit.max(1);
        self
    }

    /// Attach a durable [`IdempotencyStore`] for at-most-one effect within its retention window.
    pub fn with_idempotency_store(mut self, store: Arc<IdempotencyStore>) -> Self {
        self.dedup = Some(store);
        self
    }

    /// Attach an explicit [`OwnershipLedger`] (and optional snapshot path for crash persistence).
    pub fn with_ownership_ledger(
        mut self,
        ledger: Arc<Mutex<OwnershipLedger>>,
        snapshot_path: Option<PathBuf>,
    ) -> Self {
        self.ownership_ledger = Some(ledger);
        self.ownership_snapshot_path = snapshot_path;
        self
    }

    /// Attach a [`TraceCollector`] for unified cross-machine recording.
    pub fn with_trace_collector(mut self, trace: TraceCollector) -> Self {
        self.trace = Some(trace);
        self
    }

    /// Register a unary RPC method handler.
    pub fn register_unary(&mut self, method: impl Into<String>, handler: UnaryHandler) {
        self.unary_handlers.insert(method.into(), handler);
    }

    /// Register a server-streaming RPC method handler.
    pub fn register_stream(&mut self, method: impl Into<String>, handler: StreamHandler) {
        self.stream_handlers.insert(method.into(), handler);
    }

    /// Current server schema version.
    pub fn schema_version(&self) -> SchemaVersion {
        self.schema_version
    }

    fn try_acquire_slot(&self) -> Result<InFlightGuard<'_>, RpcV2Error> {
        let prev = self.in_flight.fetch_add(1, Ordering::SeqCst);
        if prev as usize >= self.max_in_flight {
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            return Err(RpcV2Error::Overloaded);
        }
        Ok(InFlightGuard { server: self })
    }

    /// Dispatch a unary request (identical path for local in-process and TCP calls).
    pub fn dispatch_unary(&self, req: &RpcV2Request, cancel: CancellationToken) -> RpcV2Response {
        let now = now_unix_ms();
        let payload_hash = sha256(&req.message.encode());
        let server_span = self
            .trace
            .as_ref()
            .map_or(req.trace.span_id, TraceCollector::alloc_span_id);
        let child_trace = TraceContext {
            trace_id: req.trace.trace_id,
            span_id: server_span,
            parent_span_id: req.trace.span_id,
            flags: req.trace.flags,
        };
        if let Some(tc) = &self.trace {
            tc.record(
                child_trace.trace_id,
                child_trace.span_id,
                child_trace.parent_span_id,
                TraceEventKind::ServerRecv,
                &req.method,
                req.idempotency_key.as_deref(),
                payload_hash,
                [0u8; 32],
                Vec::new(),
                "unary",
            );
        }

        let finish_err = |err: RpcV2Error| {
            if let Some(tc) = &self.trace {
                tc.record(
                    child_trace.trace_id,
                    child_trace.span_id,
                    child_trace.parent_span_id,
                    TraceEventKind::Error,
                    &req.method,
                    req.idempotency_key.as_deref(),
                    payload_hash,
                    sha256(err.code().as_bytes()),
                    Vec::new(),
                    err.to_string(),
                );
            }
            RpcV2Response {
                request_id: req.request_id,
                server_version: self.schema_version,
                replayed: false,
                result: Err(err),
            }
        };

        let _slot = match self.try_acquire_slot() {
            Ok(g) => g,
            Err(e) => return finish_err(e),
        };
        if let Err(e) = check_schema_compat(
            req.message.version,
            self.schema_version,
            req.features,
            self.supported_required_features,
        ) {
            return finish_err(e);
        }
        let deadline = Deadline {
            deadline_ms: req.deadline_ms,
        };
        if deadline.is_expired(now) {
            return finish_err(RpcV2Error::DeadlineExceeded {
                deadline_ms: req.deadline_ms,
                observed_ms: now,
            });
        }
        if cancel.is_cancelled() {
            return finish_err(RpcV2Error::Cancelled);
        }
        let Some(handler) = self.unary_handlers.get(&req.method) else {
            return finish_err(RpcV2Error::Remote {
                code: "E_RPC2_UNKNOWN_METHOD".into(),
                message: format!("unknown method `{}`", req.method),
            });
        };

        // Check durable idempotency store before applying ownership or running the handler.
        let dedup_guard = match (&self.dedup, &req.idempotency_key) {
            (Some(store), Some(key)) => {
                match store.begin(key, payload_hash, req.created_at_ms, now) {
                    Ok(DedupLookup::Replay(bytes)) => match VersionedMessage::decode(&bytes) {
                        Ok(msg) => {
                            let digest = sha256(&bytes);
                            if let Some(tc) = &self.trace {
                                tc.record(
                                    child_trace.trace_id,
                                    child_trace.span_id,
                                    child_trace.parent_span_id,
                                    TraceEventKind::WalCommit,
                                    &req.method,
                                    Some(key),
                                    payload_hash,
                                    digest,
                                    Vec::new(),
                                    "replayed",
                                );
                                tc.record(
                                    child_trace.trace_id,
                                    child_trace.span_id,
                                    child_trace.parent_span_id,
                                    TraceEventKind::ServerSend,
                                    &req.method,
                                    Some(key),
                                    payload_hash,
                                    digest,
                                    Vec::new(),
                                    "replayed",
                                );
                            }
                            return RpcV2Response {
                                request_id: req.request_id,
                                server_version: self.schema_version,
                                replayed: true,
                                result: Ok(msg),
                            };
                        }
                        Err(e) => return finish_err(e),
                    },
                    Ok(DedupLookup::Conflict) => {
                        return finish_err(RpcV2Error::IdempotencyConflict { key: key.clone() });
                    }
                    Ok(DedupLookup::Expired) => {
                        return finish_err(RpcV2Error::IdempotencyWindowExpired {
                            key: key.clone(),
                        });
                    }
                    Ok(DedupLookup::Execute(g)) => Some(g),
                    Err(e) => return finish_err(e),
                }
            }
            _ => None,
        };

        // Validate ownership transfer without advancing epoch or persisting before handler & WAL commit succeed.
        if let (Some(tx), Some(ledger_arc)) = (&req.ownership, &self.ownership_ledger) {
            let check_res = ledger_arc
                .lock()
                .map_err(|_| RpcV2Error::Protocol("ownership ledger poisoned".into()))
                .and_then(|ledger| ledger.validate_transfer(tx, now));
            if let Err(e) = check_res {
                return finish_err(e);
            }
        }

        let ctx = CallContext {
            trace: child_trace,
            deadline,
            cancel: cancel.clone(),
            ownership: req.ownership.as_ref(),
            idempotency_key: req.idempotency_key.as_deref(),
        };
        let out = match handler(&ctx, &req.message) {
            Ok(out) => out,
            Err(e) => return finish_err(e),
        };
        let encoded_msg = out.message.encode();
        let resp_digest = sha256(&encoded_msg);

        // Advance ownership in memory before WAL commit (rolling back if WAL commit fails),
        // then persist the ownership snapshot atomically.
        let applied_ownership = if let (Some(tx), Some(ledger_arc)) =
            (&req.ownership, &self.ownership_ledger)
        {
            let res = ledger_arc
                .lock()
                .map_err(|_| RpcV2Error::Protocol("ownership ledger poisoned".into()))
                .and_then(|mut ledger| {
                    let prev = ledger.get(tx.resource_id);
                    ledger.apply_transfer(tx, now_unix_ms())?;
                    Ok(prev)
                });
            match res {
                Ok(prev) => Some((tx, ledger_arc, prev)),
                Err(e) => return finish_err(e),
            }
        } else {
            None
        };

        if let (Some(store), Some(guard)) = (&self.dedup, dedup_guard) {
            if let Err(e) = store.commit(guard, encoded_msg, now_unix_ms()) {
                if let Some((tx, ledger_arc, prev)) = applied_ownership {
                    if let Ok(mut ledger) = ledger_arc.lock() {
                        ledger.restore_entry(tx.resource_id, prev);
                    }
                }
                return finish_err(e);
            }
            if let Some(tc) = &self.trace {
                tc.record(
                    child_trace.trace_id,
                    child_trace.span_id,
                    child_trace.parent_span_id,
                    TraceEventKind::WalCommit,
                    &req.method,
                    req.idempotency_key.as_deref(),
                    payload_hash,
                    resp_digest,
                    Vec::new(),
                    "committed",
                );
            }
        }

        if let Some((tx, ledger_arc, prev)) = applied_ownership {
            if let Some(path) = &self.ownership_snapshot_path {
                let persist_res = ledger_arc
                    .lock()
                    .map_err(|_| RpcV2Error::Protocol("ownership ledger poisoned".into()))
                    .and_then(|mut ledger| {
                        let tmp = path.with_extension("sown.tmp");
                        let snap = ledger.encode();
                        let write_res = File::create(&tmp).and_then(|mut f| {
                            f.write_all(&snap)?;
                            f.sync_all()
                        });
                        if let Err(e) = write_res.and_then(|()| fs::rename(&tmp, path)) {
                            ledger.restore_entry(tx.resource_id, prev);
                            return Err(RpcV2Error::Protocol(format!(
                                "persist ownership snap: {e}"
                            )));
                        }
                        if let Some(parent) = path.parent() {
                            sync_dir(parent);
                        }
                        Ok(())
                    });
                if let Err(e) = persist_res {
                    return finish_err(e);
                }
            }
            if let Some(tc) = &self.trace {
                let encoded = tx.encode();
                tc.record(
                    child_trace.trace_id,
                    child_trace.span_id,
                    child_trace.parent_span_id,
                    TraceEventKind::OwnershipTransfer,
                    &req.method,
                    req.idempotency_key.as_deref(),
                    payload_hash,
                    sha256(&encoded),
                    encoded,
                    format!("epoch={}", tx.epoch),
                );
            }
        }

        if let (Some(tc), Some(meta)) = (&self.trace, &out.decision) {
            tc.record(
                child_trace.trace_id,
                child_trace.span_id,
                child_trace.parent_span_id,
                TraceEventKind::HandlerDecision,
                &req.method,
                req.idempotency_key.as_deref(),
                payload_hash,
                meta.result_digest,
                meta.replay_input.clone(),
                meta.detail.clone(),
            );
        }

        if let Some(tc) = &self.trace {
            let detail = if req.idempotency_key.is_some() && self.dedup.is_some() {
                "committed"
            } else {
                "ok"
            };
            tc.record(
                child_trace.trace_id,
                child_trace.span_id,
                child_trace.parent_span_id,
                TraceEventKind::ServerSend,
                &req.method,
                req.idempotency_key.as_deref(),
                payload_hash,
                resp_digest,
                Vec::new(),
                detail,
            );
        }

        RpcV2Response {
            request_id: req.request_id,
            server_version: self.schema_version,
            replayed: false,
            result: Ok(out.message),
        }
    }

    /// Dispatch a streaming request, emitting ordered items through `emit`.
    pub fn dispatch_stream(
        &self,
        req: &RpcV2Request,
        cancel: CancellationToken,
        emit: &mut dyn FnMut(VersionedMessage) -> Result<(), RpcV2Error>,
    ) -> Result<(), RpcV2Error> {
        let now = now_unix_ms();
        let payload_hash = sha256(&req.message.encode());
        let server_span = self
            .trace
            .as_ref()
            .map_or(req.trace.span_id, TraceCollector::alloc_span_id);
        let child_trace = TraceContext {
            trace_id: req.trace.trace_id,
            span_id: server_span,
            parent_span_id: req.trace.span_id,
            flags: req.trace.flags,
        };
        if let Some(tc) = &self.trace {
            tc.record(
                child_trace.trace_id,
                child_trace.span_id,
                child_trace.parent_span_id,
                TraceEventKind::ServerRecv,
                &req.method,
                req.idempotency_key.as_deref(),
                payload_hash,
                [0u8; 32],
                Vec::new(),
                "stream_open",
            );
        }
        let _slot = self.try_acquire_slot()?;
        check_schema_compat(
            req.message.version,
            self.schema_version,
            req.features,
            self.supported_required_features,
        )?;
        let deadline = Deadline {
            deadline_ms: req.deadline_ms,
        };
        if deadline.is_expired(now) {
            return Err(RpcV2Error::DeadlineExceeded {
                deadline_ms: req.deadline_ms,
                observed_ms: now,
            });
        }
        if cancel.is_cancelled() {
            return Err(RpcV2Error::Cancelled);
        }
        let Some(handler) = self.stream_handlers.get(&req.method) else {
            return Err(RpcV2Error::Remote {
                code: "E_RPC2_UNKNOWN_METHOD".into(),
                message: format!("unknown stream method `{}`", req.method),
            });
        };
        let ctx = CallContext {
            trace: child_trace,
            deadline,
            cancel: cancel.clone(),
            ownership: req.ownership.as_ref(),
            idempotency_key: req.idempotency_key.as_deref(),
        };
        let mut seq = 0u64;
        let mut wrapped_emit = |item: VersionedMessage| -> Result<(), RpcV2Error> {
            let t = now_unix_ms();
            if ctx.cancel.is_cancelled() {
                return Err(RpcV2Error::Cancelled);
            }
            if ctx.deadline.is_expired(t) {
                return Err(RpcV2Error::DeadlineExceeded {
                    deadline_ms: ctx.deadline.deadline_ms,
                    observed_ms: t,
                });
            }
            if let Some(tc) = &self.trace {
                tc.record(
                    child_trace.trace_id,
                    child_trace.span_id,
                    child_trace.parent_span_id,
                    TraceEventKind::StreamChunk,
                    &req.method,
                    None,
                    payload_hash,
                    sha256(&item.encode()),
                    Vec::new(),
                    format!("seq={seq}"),
                );
            }
            seq = seq.saturating_add(1);
            emit(item)
        };
        handler(&ctx, &req.message, &mut wrapped_emit)
    }
}

struct InFlightGuard<'a> {
    server: &'a RpcV2Server,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.server.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Multi-threaded loopback/TCP host serving an [`RpcV2Server`].
pub struct TcpRpcServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl TcpRpcServer {
    /// Bind `addr` (e.g. `127.0.0.1:0`) and begin accepting `SRP2` connections.
    pub fn bind(addr: SocketAddr, server: Arc<RpcV2Server>) -> Result<Self, RpcV2Error> {
        Self::bind_inner(addr, server, None)
    }

    /// Bind `addr` sharing an [`AdmissionBudget`] with other TCP and UDP transports.
    pub fn bind_with_budget(
        addr: SocketAddr,
        server: Arc<RpcV2Server>,
        budget: AdmissionBudget,
    ) -> Result<Self, RpcV2Error> {
        Self::bind_inner(addr, server, Some(budget))
    }

    fn bind_inner(
        addr: SocketAddr,
        server: Arc<RpcV2Server>,
        budget: Option<AdmissionBudget>,
    ) -> Result<Self, RpcV2Error> {
        let listener_lease = match &budget {
            Some(b) => Some(
                b.try_reserve_connection(TransportKind::Tcp)
                    .map_err(|_| RpcV2Error::Overloaded)?,
            ),
            None => None,
        };
        let listener = TcpListener::bind(addr)
            .map_err(|e| RpcV2Error::Protocol(format!("bind {addr}: {e}")))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| RpcV2Error::Protocol(format!("nonblocking listener: {e}")))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| RpcV2Error::Protocol(format!("local_addr: {e}")))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let _listener_lease = listener_lease;
            let mut conns = Vec::new();
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let leases = match &budget {
                            Some(b) => {
                                let (Ok(conn_l), Ok(work_l)) = (
                                    b.try_reserve_connection(TransportKind::Tcp),
                                    b.try_reserve_worker(),
                                ) else {
                                    drop(stream);
                                    continue;
                                };
                                Some((conn_l, work_l))
                            }
                            None => None,
                        };
                        let srv = Arc::clone(&server);
                        let stop_conn = Arc::clone(&stop_bg);
                        conns.push(thread::spawn(move || {
                            let _leases = leases;
                            serve_connection(stream, srv, stop_conn);
                        }));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for h in conns {
                let _ = h.join();
            }
        });
        Ok(Self {
            addr: local_addr,
            stop,
            accept_thread: Some(handle),
        })
    }

    /// Listening socket address.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Request graceful stop and join listener + active connection threads.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.accept_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for TcpRpcServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn serve_connection(stream: TcpStream, server: Arc<RpcV2Server>, stop: Arc<AtomicBool>) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut reader = match stream.try_clone() {
        Ok(r) => r,
        Err(_) => return,
    };
    let writer = Arc::new(Mutex::new(stream));
    let active: Arc<Mutex<BTreeMap<u64, CancellationToken>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let mut workers = Vec::new();

    while !stop.load(Ordering::Relaxed) {
        let (kind, body) = match read_frame_poll(&mut reader, None, None, None) {
            Ok(FramePoll::Frame(k, b)) => (k, b),
            Ok(FramePoll::WouldBlock) => continue,
            Ok(FramePoll::Eof) | Err(_) => break,
        };
        match kind {
            FrameKind::Cancel => {
                if let Ok(req_id) = decode_cancel_body(&body) {
                    if let Ok(map) = active.lock() {
                        if let Some(tok) = map.get(&req_id) {
                            tok.cancel();
                        }
                    }
                }
            }
            FrameKind::UnaryRequest => {
                let Ok(req) = RpcV2Request::decode_body(&body) else {
                    let bad = RpcV2Response {
                        request_id: 0,
                        server_version: server.schema_version(),
                        replayed: false,
                        result: Err(RpcV2Error::CorruptFrame("invalid UnaryRequest body")),
                    };
                    if let Ok(mut w) = writer.lock() {
                        let _ = write_frame(&mut *w, FrameKind::UnaryResponse, &bad.encode_body());
                    }
                    continue;
                };
                let req_id = req.request_id;
                let tok = CancellationToken::new();
                if let Ok(mut map) = active.lock() {
                    map.insert(req_id, tok.clone());
                }
                let srv = Arc::clone(&server);
                let wr = Arc::clone(&writer);
                let act = Arc::clone(&active);
                workers.push(thread::spawn(move || {
                    let resp = srv.dispatch_unary(&req, tok);
                    if let Ok(mut map) = act.lock() {
                        map.remove(&req_id);
                    }
                    if let Ok(mut w) = wr.lock() {
                        let _ = write_frame(&mut *w, FrameKind::UnaryResponse, &resp.encode_body());
                    }
                }));
            }
            FrameKind::StreamOpen => {
                let Ok(req) = RpcV2Request::decode_body(&body) else {
                    let end = StreamFrame {
                        request_id: 0,
                        seq: 0,
                        item: None,
                        error: Some(RpcV2Error::CorruptFrame("invalid StreamOpen body")),
                    };
                    if let Ok(mut w) = writer.lock() {
                        let _ = write_frame(&mut *w, FrameKind::StreamEnd, &end.encode_body());
                    }
                    continue;
                };
                let req_id = req.request_id;
                let tok = CancellationToken::new();
                if let Ok(mut map) = active.lock() {
                    map.insert(req_id, tok.clone());
                }
                let srv = Arc::clone(&server);
                let wr = Arc::clone(&writer);
                let act = Arc::clone(&active);
                workers.push(thread::spawn(move || {
                    let mut seq = 0u64;
                    let mut send_err = false;
                    let res = srv.dispatch_stream(&req, tok, &mut |item| {
                        let frame = StreamFrame {
                            request_id: req_id,
                            seq,
                            item: Some(item),
                            error: None,
                        };
                        seq = seq.saturating_add(1);
                        let mut w = wr
                            .lock()
                            .map_err(|_| RpcV2Error::Protocol("writer poisoned".into()))?;
                        if let Err(e) = write_frame(&mut *w, FrameKind::StreamItem, &frame.encode_body()) {
                            send_err = true;
                            return Err(e);
                        }
                        Ok(())
                    });
                    if let Ok(mut map) = act.lock() {
                        map.remove(&req_id);
                    }
                    if !send_err {
                        let end = StreamFrame {
                            request_id: req_id,
                            seq,
                            item: None,
                            error: res.err(),
                        };
                        if let Ok(mut w) = wr.lock() {
                            let _ = write_frame(&mut *w, FrameKind::StreamEnd, &end.encode_body());
                        }
                    }
                }));
            }
            _ => {}
        }
    }
    // Only cancel active handlers on server stop (or explicit Cancel frame), NOT on clean
    // client write-half EOF (half-close), so in-flight reordered/slow requests finish replying.
    if stop.load(Ordering::Relaxed) {
        if let Ok(map) = active.lock() {
            for tok in map.values() {
                tok.cancel();
            }
        }
    }
    for h in workers {
        let _ = h.join();
    }
}

/// Bounded retry policy applied only to retry-safe calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Maximum total attempts including the initial attempt (`>= 1`).
    pub max_attempts: u32,
    /// Initial retry backoff in milliseconds.
    pub base_backoff_ms: u64,
    /// Maximum retry backoff in milliseconds.
    pub max_backoff_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_backoff_ms: 10,
            max_backoff_ms: 100,
        }
    }
}

impl RetryPolicy {
    fn backoff_ms(self, attempt: u32, remaining_ms: u64) -> u64 {
        let shift = attempt.saturating_sub(1).min(10);
        let scaled = self.base_backoff_ms.saturating_mul(1u64 << shift);
        scaled.min(self.max_backoff_ms).min(remaining_ms.saturating_sub(1))
    }
}

/// Provider endpoint selector: moving a provider across machines changes one line.
///
/// ```ignore
/// let worker = ProviderEndpoint::Local(worker_server);
/// // Move to another machine:
/// let worker = ProviderEndpoint::Remote(worker_addr);
/// ```
#[derive(Clone)]
pub enum ProviderEndpoint {
    /// Dispatch directly in-process using the identical `SRP2` handler and checks.
    Local(Arc<RpcV2Server>),
    /// Dispatch over TCP to a remote process/machine.
    Remote(SocketAddr),
}

/// Client configuration controlling timeouts, retry bounds, and trace capture.
#[derive(Clone)]
pub struct ClientConfig {
    /// Retry bounds for safe calls.
    pub retry_policy: RetryPolicy,
    /// Per-attempt socket connect/read/write timeout.
    pub io_timeout: Duration,
    /// Optional client-side trace collector for unified recordings.
    pub trace: Option<TraceCollector>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            retry_policy: RetryPolicy::default(),
            io_timeout: Duration::from_millis(500),
            trace: None,
        }
    }
}

/// Client stub supporting unary and streaming typed RPC across [`ProviderEndpoint`].
pub struct RpcV2Client {
    endpoint: ProviderEndpoint,
    cfg: ClientConfig,
    budget: Option<AdmissionBudget>,
    next_request_id: AtomicU64,
}

impl RpcV2Client {
    /// Bind a client to either a local in-process server or a remote TCP endpoint.
    pub fn connect(endpoint: ProviderEndpoint, cfg: ClientConfig) -> Self {
        Self {
            endpoint,
            cfg,
            budget: None,
            next_request_id: AtomicU64::new(1),
        }
    }

    /// Share an [`AdmissionBudget`] across outbound TCP dials and other transports.
    pub fn with_budget(mut self, budget: AdmissionBudget) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Invoke a unary RPC with bounded idempotency-gated retries, deadline, cancel, and tracing.
    #[allow(clippy::too_many_arguments)]
    pub fn call(
        &self,
        method: &str,
        features: u32,
        idempotency: IdempotencyClass,
        idempotency_key: Option<String>,
        ownership: Option<OwnershipTransfer>,
        deadline: Deadline,
        cancel: &CancellationToken,
        trace: TraceContext,
        message: VersionedMessage,
    ) -> Result<RpcV2Response, RpcV2Error> {
        let created_at_ms = now_unix_ms();
        let payload_hash = sha256(&message.encode());
        let max_attempts = self.cfg.retry_policy.max_attempts.max(1);
        let mut attempt = 0u32;

        loop {
            attempt += 1;
            let now = now_unix_ms();
            if cancel.is_cancelled() {
                return Err(RpcV2Error::Cancelled);
            }
            if deadline.is_expired(now) {
                return Err(RpcV2Error::DeadlineExceeded {
                    deadline_ms: deadline.deadline_ms,
                    observed_ms: now,
                });
            }
            let req_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
            let req = RpcV2Request {
                request_id: req_id,
                features,
                idempotency,
                trace,
                created_at_ms,
                deadline_ms: deadline.deadline_ms,
                method: method.to_owned(),
                idempotency_key: idempotency_key.clone(),
                ownership: ownership.clone(),
                message: message.clone(),
            };
            if let Some(tc) = &self.cfg.trace {
                let kind = if attempt == 1 {
                    TraceEventKind::ClientCall
                } else {
                    TraceEventKind::ClientRetry
                };
                tc.record(
                    trace.trace_id,
                    trace.span_id,
                    trace.parent_span_id,
                    kind,
                    method,
                    idempotency_key.as_deref(),
                    payload_hash,
                    [0u8; 32],
                    Vec::new(),
                    format!("attempt={attempt}"),
                );
            }

            let attempt_res = match &self.endpoint {
                ProviderEndpoint::Local(server) => Ok(server.dispatch_unary(&req, cancel.clone())),
                ProviderEndpoint::Remote(addr) => round_trip_tcp(
                    *addr,
                    &req,
                    cancel,
                    self.cfg.io_timeout,
                    deadline,
                    self.budget.as_ref(),
                ),
            };

            match attempt_res {
                Ok(resp) => {
                    validate_response_header(&req, &resp)?;
                    match &resp.result {
                    Ok(ok_msg) => {
                        if let Some(tc) = &self.cfg.trace {
                            tc.record(
                                trace.trace_id,
                                trace.span_id,
                                trace.parent_span_id,
                                TraceEventKind::ClientRecv,
                                method,
                                idempotency_key.as_deref(),
                                payload_hash,
                                sha256(&ok_msg.encode()),
                                Vec::new(),
                                if resp.replayed { "replayed" } else { "ok" },
                            );
                        }
                        return Ok(resp);
                    }
                    Err(e) if e.is_transient() => {
                        if let Some(next_err) = self.decide_next_retry(
                            method,
                            idempotency,
                            idempotency_key.is_some(),
                            e.clone(),
                            attempt,
                            max_attempts,
                            deadline,
                            cancel,
                        ) {
                            return Err(next_err);
                        }
                    }
                    Err(_) => return Ok(resp),
                    }
                }
                Err(err) => {
                    if let Some(tc) = &self.cfg.trace {
                        tc.record(
                            trace.trace_id,
                            trace.span_id,
                            trace.parent_span_id,
                            TraceEventKind::Error,
                            method,
                            idempotency_key.as_deref(),
                            payload_hash,
                            sha256(err.code().as_bytes()),
                            Vec::new(),
                            err.to_string(),
                        );
                    }
                    if let Some(next_err) = self.decide_next_retry(
                        method,
                        idempotency,
                        idempotency_key.is_some(),
                        err,
                        attempt,
                        max_attempts,
                        deadline,
                        cancel,
                    ) {
                        return Err(next_err);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn decide_next_retry(
        &self,
        method: &str,
        idempotency: IdempotencyClass,
        has_key: bool,
        err: RpcV2Error,
        attempt: u32,
        max_attempts: u32,
        deadline: Deadline,
        cancel: &CancellationToken,
    ) -> Option<RpcV2Error> {
        if !err.is_transient() {
            return Some(err);
        }
        let stage = err.link_stage().unwrap_or(LinkStage::InFlightOrAfterCommit);
        let safe = match stage {
            LinkStage::BeforeSend => true,
            LinkStage::InFlightOrAfterCommit => match idempotency {
                IdempotencyClass::IdempotentRead => true,
                IdempotencyClass::IdempotentWrite => has_key,
                IdempotencyClass::NonIdempotent => false,
            },
        };
        if !safe {
            return Some(RpcV2Error::NonIdempotentRetryRefused {
                method: method.to_owned(),
                stage,
            });
        }
        if cancel.is_cancelled() {
            return Some(RpcV2Error::Cancelled);
        }
        if attempt >= max_attempts {
            return Some(RpcV2Error::RetryExhausted {
                attempts: attempt,
                last_error: Box::new(err),
            });
        }
        let now = now_unix_ms();
        if deadline.is_expired(now) {
            return Some(RpcV2Error::DeadlineExceeded {
                deadline_ms: deadline.deadline_ms,
                observed_ms: now,
            });
        }
        let sleep_ms = self
            .cfg
            .retry_policy
            .backoff_ms(attempt, deadline.remaining_ms(now));
        if sleep_ms > 0 {
            thread::sleep(Duration::from_millis(sleep_ms));
        }
        None
    }

    /// Open a server-streaming RPC yielding ordered items until `StreamEnd` or typed error.
    pub fn call_stream(
        &self,
        method: &str,
        features: u32,
        deadline: Deadline,
        cancel: CancellationToken,
        trace: TraceContext,
        message: VersionedMessage,
    ) -> Result<Vec<VersionedMessage>, RpcV2Error> {
        let mut items = Vec::new();
        self.call_stream_with(method, features, deadline, cancel, trace, message, |item| {
            items.push(item);
            Ok(())
        })?;
        Ok(items)
    }

    /// Open a server-streaming RPC and invoke `on_item` as each ordered item arrives.
    ///
    /// Returning `Err(...)` or tripping `cancel` immediately sends a `Cancel` frame upstream.
    #[allow(clippy::too_many_arguments)]
    pub fn call_stream_with(
        &self,
        method: &str,
        features: u32,
        deadline: Deadline,
        cancel: CancellationToken,
        trace: TraceContext,
        message: VersionedMessage,
        mut on_item: impl FnMut(VersionedMessage) -> Result<(), RpcV2Error>,
    ) -> Result<(), RpcV2Error> {
        let now = now_unix_ms();
        if cancel.is_cancelled() {
            return Err(RpcV2Error::Cancelled);
        }
        if deadline.is_expired(now) {
            return Err(RpcV2Error::DeadlineExceeded {
                deadline_ms: deadline.deadline_ms,
                observed_ms: now,
            });
        }
        let req_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let req = RpcV2Request {
            request_id: req_id,
            features,
            idempotency: IdempotencyClass::IdempotentRead,
            trace,
            created_at_ms: now,
            deadline_ms: deadline.deadline_ms,
            method: method.to_owned(),
            idempotency_key: None,
            ownership: None,
            message,
        };
        if let Some(tc) = &self.cfg.trace {
            tc.record(
                trace.trace_id,
                trace.span_id,
                trace.parent_span_id,
                TraceEventKind::ClientCall,
                method,
                None,
                sha256(&req.message.encode()),
                [0u8; 32],
                Vec::new(),
                "stream_open",
            );
        }
        match &self.endpoint {
            ProviderEndpoint::Local(server) => server.dispatch_stream(&req, cancel, &mut on_item),
            ProviderEndpoint::Remote(addr) => {
                let _lease = match &self.budget {
                    Some(b) => Some(
                        b.try_reserve_connection(TransportKind::Tcp)
                            .map_err(|_| RpcV2Error::Overloaded)?,
                    ),
                    None => None,
                };
                let connect_timeout = self
                    .cfg
                    .io_timeout
                    .min(Duration::from_millis(deadline.remaining_ms(now).max(1)));
                let mut stream = TcpStream::connect_timeout(addr, connect_timeout).map_err(
                    |e| RpcV2Error::LinkLost {
                        stage: LinkStage::BeforeSend,
                        detail: format!("connect failed: {e}"),
                    },
                )?;
                let _ = stream.set_nodelay(true);
                let poll_timeout = self.cfg.io_timeout.min(Duration::from_millis(50));
                let _ = stream.set_read_timeout(Some(poll_timeout));
                let _ = stream.set_write_timeout(Some(self.cfg.io_timeout));
                write_frame(&mut stream, FrameKind::StreamOpen, &req.encode_body())?;
                let mut expected_seq = 0u64;
                let mut io_deadline = Instant::now() + self.cfg.io_timeout;
                loop {
                    if cancel.is_cancelled() {
                        let _ = write_frame(
                            &mut stream,
                            FrameKind::Cancel,
                            &encode_cancel_body(req_id),
                        );
                        if let Some(tc) = &self.cfg.trace {
                            tc.record(
                                trace.trace_id,
                                trace.span_id,
                                trace.parent_span_id,
                                TraceEventKind::ClientCancel,
                                method,
                                None,
                                [0u8; 32],
                                [0u8; 32],
                                Vec::new(),
                                "stream_cancelled",
                            );
                        }
                        return Err(RpcV2Error::Cancelled);
                    }
                    let t = now_unix_ms();
                    if deadline.is_expired(t) {
                        let _ = write_frame(
                            &mut stream,
                            FrameKind::Cancel,
                            &encode_cancel_body(req_id),
                        );
                        return Err(RpcV2Error::DeadlineExceeded {
                            deadline_ms: deadline.deadline_ms,
                            observed_ms: t,
                        });
                    }
                    if Instant::now() >= io_deadline {
                        let _ = write_frame(
                            &mut stream,
                            FrameKind::Cancel,
                            &encode_cancel_body(req_id),
                        );
                        return Err(RpcV2Error::LinkLost {
                            stage: LinkStage::InFlightOrAfterCommit,
                            detail: "stream io_timeout exceeded".into(),
                        });
                    }
                    let (kind, body) = match read_frame_poll(
                        &mut stream,
                        Some(io_deadline),
                        Some(deadline),
                        Some(&cancel),
                    )? {
                        FramePoll::Frame(k, b) => (k, b),
                        FramePoll::WouldBlock => continue,
                        FramePoll::Eof => {
                            return Err(RpcV2Error::LinkLost {
                                stage: LinkStage::InFlightOrAfterCommit,
                                detail: "stream closed before StreamEnd".into(),
                            });
                        }
                    };
                    io_deadline = Instant::now() + self.cfg.io_timeout;
                    let sf = StreamFrame::decode_body(&body)?;
                    if sf.request_id != req_id {
                        let allow_zero =
                            sf.request_id == 0 && matches!(sf.error, Some(RpcV2Error::CorruptFrame(_)));
                        if !allow_zero {
                            return Err(RpcV2Error::Protocol("stream request_id mismatch".into()));
                        }
                    }
                    if sf.seq != expected_seq {
                        return Err(RpcV2Error::Protocol(format!(
                            "stream out-of-order seq: expected {expected_seq}, got {}",
                            sf.seq
                        )));
                    }
                    match kind {
                        FrameKind::StreamItem => {
                            expected_seq = expected_seq.saturating_add(1);
                            let Some(item) = sf.item else {
                                return Err(RpcV2Error::CorruptFrame("StreamItem missing payload"));
                            };
                            if let Err(e) = on_item(item) {
                                let _ = write_frame(
                                    &mut stream,
                                    FrameKind::Cancel,
                                    &encode_cancel_body(req_id),
                                );
                                return Err(e);
                            }
                        }
                        FrameKind::StreamEnd => {
                            if let Some(err) = sf.error {
                                return Err(err);
                            }
                            return Ok(());
                        }
                        _ => {
                            return Err(RpcV2Error::Protocol("unexpected frame kind on stream".into()));
                        }
                    }
                }
            }
        }
    }
}

fn validate_response_header(req: &RpcV2Request, resp: &RpcV2Response) -> Result<(), RpcV2Error> {
    if resp.request_id != req.request_id {
        let allow_zero =
            resp.request_id == 0 && matches!(resp.result, Err(RpcV2Error::CorruptFrame(_)));
        if !allow_zero {
            return Err(RpcV2Error::Protocol("response request_id mismatch".into()));
        }
    }
    if resp.result.is_ok() && resp.server_version.major != req.message.version.major {
        return Err(RpcV2Error::SchemaIncompatible {
            local: req.message.version,
            remote: resp.server_version,
            reason: format!(
                "server major version mismatch: client={} server={}",
                req.message.version, resp.server_version
            ),
        });
    }
    Ok(())
}

fn round_trip_tcp(
    addr: SocketAddr,
    req: &RpcV2Request,
    cancel: &CancellationToken,
    io_timeout: Duration,
    deadline: Deadline,
    budget: Option<&AdmissionBudget>,
) -> Result<RpcV2Response, RpcV2Error> {
    let _lease = match budget {
        Some(b) => Some(
            b.try_reserve_connection(TransportKind::Tcp)
                .map_err(|_| RpcV2Error::Overloaded)?,
        ),
        None => None,
    };
    let connect_timeout = io_timeout.min(Duration::from_millis(deadline.remaining_ms(now_unix_ms()).max(1)));
    let mut stream = TcpStream::connect_timeout(&addr, connect_timeout).map_err(|e| RpcV2Error::LinkLost {
        stage: LinkStage::BeforeSend,
        detail: format!("connect failed: {e}"),
    })?;
    let _ = stream.set_nodelay(true);
    let poll_timeout = io_timeout.min(Duration::from_millis(50));
    let _ = stream.set_read_timeout(Some(poll_timeout));
    let _ = stream.set_write_timeout(Some(io_timeout));
    write_frame(&mut stream, FrameKind::UnaryRequest, &req.encode_body())?;
    let io_deadline = Instant::now() + io_timeout;
    loop {
        if cancel.is_cancelled() {
            let _ = write_frame(
                &mut stream,
                FrameKind::Cancel,
                &encode_cancel_body(req.request_id),
            );
            return Err(RpcV2Error::Cancelled);
        }
        let now = now_unix_ms();
        if deadline.is_expired(now) {
            let _ = write_frame(
                &mut stream,
                FrameKind::Cancel,
                &encode_cancel_body(req.request_id),
            );
            return Err(RpcV2Error::DeadlineExceeded {
                deadline_ms: deadline.deadline_ms,
                observed_ms: now,
            });
        }
        if Instant::now() >= io_deadline {
            let _ = write_frame(
                &mut stream,
                FrameKind::Cancel,
                &encode_cancel_body(req.request_id),
            );
            return Err(RpcV2Error::LinkLost {
                stage: LinkStage::InFlightOrAfterCommit,
                detail: "io_timeout exceeded".into(),
            });
        }
        match read_frame_poll(&mut stream, Some(io_deadline), Some(deadline), Some(cancel)) {
            Ok(FramePoll::Frame(FrameKind::UnaryResponse, body)) => {
                let resp = RpcV2Response::decode_body(&body)?;
                validate_response_header(req, &resp)?;
                return Ok(resp);
            }
            Ok(FramePoll::Frame(_, _)) => {
                return Err(RpcV2Error::Protocol(
                    "unexpected frame kind waiting for UnaryResponse".into(),
                ));
            }
            Ok(FramePoll::Eof) => {
                return Err(RpcV2Error::LinkLost {
                    stage: LinkStage::InFlightOrAfterCommit,
                    detail: "connection closed before response".into(),
                });
            }
            Ok(FramePoll::WouldBlock) => continue,
            Err(e) => return Err(e),
        }
    }
}
