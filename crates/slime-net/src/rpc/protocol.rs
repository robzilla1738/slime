//! Versioned `SRP2` capability RPC wire protocol, TLV schema evolution,
//! deadlines, cancellation, trace context propagation, and ownership fencing.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// 4-byte binary wire magic prefix for `SRPC` v2 frames.
pub const PROTOCOL_V2_MAGIC: [u8; 4] = *b"SRP2";
/// Protocol revision number for `SRP2`.
pub const PROTOCOL_V2_VERSION: u16 = 2;
/// Hard ceiling for one encoded `SRP2` frame body (`4 MiB`).
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
/// Upper 16 feature-flag bits are mandatory; unknown bits must be rejected.
pub const FEATURE_REQUIRED_MASK: u32 = 0xFFFF_0000;
/// Lower 16 feature-flag bits are optional; unknown bits are ignored safely.
pub const FEATURE_OPTIONAL_MASK: u32 = 0x0000_FFFF;
/// Built-in optional feature flag indicating trace propagation is attached.
pub const FEATURE_OPT_TRACE: u32 = 0x0000_0001;
/// Built-in optional feature flag indicating ownership transfer payload is attached.
pub const FEATURE_OPT_OWNERSHIP: u32 = 0x0000_0002;

/// Current wall-clock epoch time in milliseconds.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Deterministic FNV-1a 32-bit checksum shared across `SRP2` frames, WALs, and recordings.
pub fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    ((h >> 32) ^ h) as u32
}

/// Semantic major/minor version carried by every `SRP2` message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SchemaVersion {
    /// Breaking version number; sender and receiver must match.
    pub major: u16,
    /// Additive version number; unknown optional TLV fields are preserved.
    pub minor: u16,
}

impl SchemaVersion {
    /// Construct a new schema version.
    pub const fn new(major: u16, minor: u16) -> Self {
        Self { major, minor }
    }
}

impl fmt::Display for SchemaVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// Validate schema major compatibility and mandatory feature-flag support.
pub fn check_schema_compat(
    sender: SchemaVersion,
    receiver: SchemaVersion,
    wire_features: u32,
    supported_required_features: u32,
) -> Result<(), RpcV2Error> {
    if sender.major != receiver.major {
        return Err(RpcV2Error::SchemaIncompatible {
            local: receiver,
            remote: sender,
            reason: format!("major version mismatch: receiver={receiver} sender={sender}"),
        });
    }
    let required = wire_features & FEATURE_REQUIRED_MASK;
    let unknown = required & !supported_required_features;
    if unknown != 0 {
        return Err(RpcV2Error::UnknownRequiredFeature(unknown));
    }
    Ok(())
}

/// Field-tagged TLV message preserving unknown fields verbatim across relays and upgrades.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionedMessage {
    /// Schema version describing known fields in `fields`.
    pub version: SchemaVersion,
    /// Ordered `(tag, value)` pairs; unknown tags are retained untouched on decode/re-encode.
    pub fields: Vec<(u16, Vec<u8>)>,
}

impl VersionedMessage {
    /// Create an empty message at `version`.
    pub fn new(version: SchemaVersion) -> Self {
        Self {
            version,
            fields: Vec::new(),
        }
    }

    /// Set or replace field `tag` with `value`.
    pub fn set_field(&mut self, tag: u16, value: Vec<u8>) {
        if let Some((_, existing)) = self.fields.iter_mut().find(|(t, _)| *t == tag) {
            *existing = value;
        } else {
            self.fields.push((tag, value));
        }
    }

    /// Convenience helper for UTF-8 string fields.
    pub fn set_string(&mut self, tag: u16, value: &str) {
        self.set_field(tag, value.as_bytes().to_vec());
    }

    /// Convenience helper for big-endian `u64` fields.
    pub fn set_u64(&mut self, tag: u16, value: u64) {
        self.set_field(tag, value.to_be_bytes().to_vec());
    }

    /// Convenience helper for big-endian `i64` fields.
    pub fn set_i64(&mut self, tag: u16, value: i64) {
        self.set_field(tag, value.to_be_bytes().to_vec());
    }

    /// Read raw field bytes for `tag`, if present.
    pub fn get_field(&self, tag: u16) -> Option<&[u8]> {
        self.fields
            .iter()
            .find(|(t, _)| *t == tag)
            .map(|(_, v)| v.as_slice())
    }

    /// Read a UTF-8 string field.
    pub fn get_string(&self, tag: u16) -> Result<Option<String>, RpcV2Error> {
        let Some(raw) = self.get_field(tag) else {
            return Ok(None);
        };
        let s = String::from_utf8(raw.to_vec())
            .map_err(|_| RpcV2Error::CorruptFrame("non-UTF8 TLV string field"))?;
        Ok(Some(s))
    }

    /// Read a big-endian `u64` field.
    pub fn get_u64(&self, tag: u16) -> Result<Option<u64>, RpcV2Error> {
        let Some(raw) = self.get_field(tag) else {
            return Ok(None);
        };
        let bytes: [u8; 8] = raw
            .try_into()
            .map_err(|_| RpcV2Error::CorruptFrame("TLV u64 field must be 8 bytes"))?;
        Ok(Some(u64::from_be_bytes(bytes)))
    }

    /// Read a big-endian `i64` field.
    pub fn get_i64(&self, tag: u16) -> Result<Option<i64>, RpcV2Error> {
        let Some(raw) = self.get_field(tag) else {
            return Ok(None);
        };
        let bytes: [u8; 8] = raw
            .try_into()
            .map_err(|_| RpcV2Error::CorruptFrame("TLV i64 field must be 8 bytes"))?;
        Ok(Some(i64::from_be_bytes(bytes)))
    }

    /// Encode header + all TLV fields (including unknown fields) deterministically.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + self.fields.len() * 8);
        out.extend_from_slice(&self.version.major.to_be_bytes());
        out.extend_from_slice(&self.version.minor.to_be_bytes());
        let count = u32::try_from(self.fields.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&count.to_be_bytes());
        for (tag, val) in &self.fields {
            out.extend_from_slice(&tag.to_be_bytes());
            push_bytes(&mut out, val);
        }
        out
    }

    /// Decode TLV message bytes with bounded pre-allocation and strict trailing-byte rejection.
    pub fn decode(buf: &[u8]) -> Result<Self, RpcV2Error> {
        let mut cur = Cursor::new(buf);
        let major = cur.take_u16()?;
        let minor = cur.take_u16()?;
        let count = cur.take_u32()? as usize;
        if count > cur.remaining() / 6 {
            return Err(RpcV2Error::CorruptFrame("TLV field count exceeds frame size"));
        }
        let mut fields = Vec::with_capacity(count);
        let mut seen = BTreeSet::new();
        for _ in 0..count {
            let tag = cur.take_u16()?;
            if !seen.insert(tag) {
                return Err(RpcV2Error::CorruptFrame("duplicate TLV field tag"));
            }
            let val = cur.take_bytes()?.to_vec();
            fields.push((tag, val));
        }
        cur.finish("trailing bytes in VersionedMessage")?;
        Ok(Self {
            version: SchemaVersion { major, minor },
            fields,
        })
    }
}

/// Distributed trace correlation context propagated across every hop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TraceContext {
    /// Shared 128-bit trace identifier spanning client, service, and worker.
    pub trace_id: u128,
    /// Identifier of the current span.
    pub span_id: u64,
    /// Parent span identifier (`0` for root spans).
    pub parent_span_id: u64,
    /// Sampling/debug flags (`bit 0` = sampled).
    pub flags: u8,
}

impl TraceContext {
    /// Construct a root trace context.
    pub const fn root(trace_id: u128, span_id: u64) -> Self {
        Self {
            trace_id,
            span_id,
            parent_span_id: 0,
            flags: 1,
        }
    }

    /// Derive a child span inheriting `trace_id` and `flags`.
    pub const fn child(self, next_span_id: u64) -> Self {
        Self {
            trace_id: self.trace_id,
            span_id: next_span_id,
            parent_span_id: self.span_id,
            flags: self.flags,
        }
    }
}

/// Propagated absolute deadline in epoch milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deadline {
    /// Wall-clock unix ms instant after which the RPC is expired.
    pub deadline_ms: u64,
}

impl Deadline {
    /// Create a deadline `duration_ms` from `now_ms`.
    pub const fn after(now_ms: u64, duration_ms: u64) -> Self {
        Self {
            deadline_ms: now_ms.saturating_add(duration_ms),
        }
    }

    /// Remaining time in milliseconds relative to `now_ms`.
    pub const fn remaining_ms(self, now_ms: u64) -> u64 {
        self.deadline_ms.saturating_sub(now_ms)
    }

    /// True if `now_ms` has reached or passed this deadline.
    pub const fn is_expired(self, now_ms: u64) -> bool {
        now_ms >= self.deadline_ms
    }

    /// Narrow this deadline for a downstream call (never extends the parent budget).
    pub const fn narrow(self, child_deadline_ms: u64) -> Self {
        if child_deadline_ms < self.deadline_ms {
            Self {
                deadline_ms: child_deadline_ms,
            }
        } else {
            self
        }
    }
}

/// Thread-safe cooperative cancellation token propagated across process hops.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    /// Create an uncancelled token.
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Signal cancellation to all holders of clones of this token.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Return whether cancellation has been signaled.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Retry-safety classification for an RPC method invocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdempotencyClass {
    /// Pure read; safe to retry after any transient fault.
    IdempotentRead,
    /// State-mutating write; safe to retry ONLY when an idempotency key is supplied.
    IdempotentWrite,
    /// Side effect without deduplication; never retried once bytes may have left the client.
    NonIdempotent,
}

impl IdempotencyClass {
    fn to_u8(self) -> u8 {
        match self {
            Self::IdempotentRead => 1,
            Self::IdempotentWrite => 2,
            Self::NonIdempotent => 3,
        }
    }

    fn from_u8(v: u8) -> Result<Self, RpcV2Error> {
        match v {
            1 => Ok(Self::IdempotentRead),
            2 => Ok(Self::IdempotentWrite),
            3 => Ok(Self::NonIdempotent),
            _ => Err(RpcV2Error::CorruptFrame("unknown IdempotencyClass tag")),
        }
    }
}

/// Point in the call lifecycle at which a transport link failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkStage {
    /// Connection failed before any request byte was transmitted.
    BeforeSend,
    /// Bytes may have been transmitted; server execution/commit status is ambiguous.
    InFlightOrAfterCommit,
}

/// Explicit value + fencing token transferring resource ownership from one node to another.
///
/// Slime never exposes transparent remote memory: ownership moves explicitly by value
/// with a monotonically increasing epoch fence so stale owners cannot double-spend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnershipTransfer {
    /// Stable identifier of the logical resource or batch being moved.
    pub resource_id: u64,
    /// Monotonic ownership epoch (`current + 1` on every valid transfer).
    pub epoch: u64,
    /// Current node releasing ownership.
    pub from_node: u32,
    /// Destination node acquiring ownership.
    pub to_node: u32,
    /// Lease expiry instant (unix ms) for the new owner.
    pub lease_expires_ms: u64,
    /// Opaque serialized resource state moved by value.
    pub payload: Vec<u8>,
}

impl OwnershipTransfer {
    /// Encode as canonical bytes for transport or trace hashing.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + self.payload.len());
        out.extend_from_slice(&self.resource_id.to_be_bytes());
        out.extend_from_slice(&self.epoch.to_be_bytes());
        out.extend_from_slice(&self.from_node.to_be_bytes());
        out.extend_from_slice(&self.to_node.to_be_bytes());
        out.extend_from_slice(&self.lease_expires_ms.to_be_bytes());
        push_bytes(&mut out, &self.payload);
        out
    }

    /// Decode an [`OwnershipTransfer`] with strict trailing-byte rejection.
    pub fn decode(buf: &[u8]) -> Result<Self, RpcV2Error> {
        let mut cur = Cursor::new(buf);
        let resource_id = cur.take_u64()?;
        let epoch = cur.take_u64()?;
        let from_node = cur.take_u32()?;
        let to_node = cur.take_u32()?;
        let lease_expires_ms = cur.take_u64()?;
        let payload = cur.take_bytes()?.to_vec();
        cur.finish("trailing bytes in OwnershipTransfer")?;
        Ok(Self {
            resource_id,
            epoch,
            from_node,
            to_node,
            lease_expires_ms,
            payload,
        })
    }
}

/// Active ownership entry tracked by [`OwnershipLedger`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnershipRecord {
    /// Current authoritative epoch.
    pub epoch: u64,
    /// Current authoritative owning node.
    pub owner_node: u32,
    /// Lease expiry in unix milliseconds.
    pub lease_expires_ms: u64,
}

/// Durable-snapshot-capable fencing ledger preventing double-spend and stale-owner writes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnershipLedger {
    entries: BTreeMap<u64, OwnershipRecord>,
}

impl OwnershipLedger {
    /// Create an empty ownership ledger.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint a brand-new resource at `epoch = 1` owned by `owner_node`.
    pub fn mint(
        &mut self,
        resource_id: u64,
        owner_node: u32,
        lease_expires_ms: u64,
    ) -> Result<OwnershipRecord, RpcV2Error> {
        if let Some(existing) = self.entries.get(&resource_id) {
            return Err(RpcV2Error::OwnershipFenced {
                resource_id,
                expected_epoch: existing.epoch.saturating_add(1),
                got_epoch: 1,
                owner: existing.owner_node,
            });
        }
        let rec = OwnershipRecord {
            epoch: 1,
            owner_node,
            lease_expires_ms,
        };
        self.entries.insert(resource_id, rec);
        Ok(rec)
    }

    /// Validate an explicit ownership transfer without mutating the ledger.
    ///
    /// Rejects stale epochs, non-monotonic jumps, `u64::MAX` overflow, wrong `from_node`,
    /// and zero/expired leases.
    pub fn validate_transfer(
        &self,
        tx: &OwnershipTransfer,
        now_ms: u64,
    ) -> Result<(), RpcV2Error> {
        if tx.lease_expires_ms <= now_ms {
            return Err(RpcV2Error::OwnershipFenced {
                resource_id: tx.resource_id,
                expected_epoch: tx.epoch,
                got_epoch: tx.epoch,
                owner: tx.from_node,
            });
        }
        match self.entries.get(&tx.resource_id).copied() {
            None => {
                if tx.epoch != 1 {
                    return Err(RpcV2Error::OwnershipFenced {
                        resource_id: tx.resource_id,
                        expected_epoch: 1,
                        got_epoch: tx.epoch,
                        owner: 0,
                    });
                }
            }
            Some(cur) => {
                let Some(expected) = cur.epoch.checked_add(1) else {
                    return Err(RpcV2Error::OwnershipFenced {
                        resource_id: tx.resource_id,
                        expected_epoch: cur.epoch,
                        got_epoch: tx.epoch,
                        owner: cur.owner_node,
                    });
                };
                if tx.epoch != expected || tx.from_node != cur.owner_node {
                    return Err(RpcV2Error::OwnershipFenced {
                        resource_id: tx.resource_id,
                        expected_epoch: expected,
                        got_epoch: tx.epoch,
                        owner: cur.owner_node,
                    });
                }
            }
        }
        Ok(())
    }

    /// Atomically validate and apply an explicit ownership transfer.
    ///
    /// Rejects stale epochs, non-monotonic jumps, `u64::MAX` saturation, wrong `from_node`
    /// (double-transfer), and zero/expired leases.
    pub fn apply_transfer(
        &mut self,
        tx: &OwnershipTransfer,
        now_ms: u64,
    ) -> Result<OwnershipRecord, RpcV2Error> {
        self.validate_transfer(tx, now_ms)?;
        let updated = OwnershipRecord {
            epoch: tx.epoch,
            owner_node: tx.to_node,
            lease_expires_ms: tx.lease_expires_ms,
        };
        self.entries.insert(tx.resource_id, updated);
        Ok(updated)
    }

    /// Restore a resource entry to `prev` (used to roll back when a downstream commit fails).
    pub(crate) fn restore_entry(&mut self, resource_id: u64, prev: Option<OwnershipRecord>) {
        match prev {
            Some(rec) => {
                self.entries.insert(resource_id, rec);
            }
            None => {
                self.entries.remove(&resource_id);
            }
        }
    }

    /// Verify that `node_id` currently owns `resource_id` at `epoch` with an active lease.
    pub fn verify_owner(
        &self,
        resource_id: u64,
        epoch: u64,
        node_id: u32,
        now_ms: u64,
    ) -> Result<(), RpcV2Error> {
        let Some(cur) = self.entries.get(&resource_id) else {
            return Err(RpcV2Error::OwnershipFenced {
                resource_id,
                expected_epoch: 1,
                got_epoch: epoch,
                owner: 0,
            });
        };
        if cur.epoch != epoch || cur.owner_node != node_id || now_ms >= cur.lease_expires_ms {
            return Err(RpcV2Error::OwnershipFenced {
                resource_id,
                expected_epoch: cur.epoch,
                got_epoch: epoch,
                owner: cur.owner_node,
            });
        }
        Ok(())
    }

    /// Look up the current ownership record for `resource_id`.
    pub fn get(&self, resource_id: u64) -> Option<OwnershipRecord> {
        self.entries.get(&resource_id).copied()
    }

    /// Encode ledger state with magic + FNV-1a checksum for durable persistence.
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(4 + self.entries.len() * 28);
        let count = u32::try_from(self.entries.len()).unwrap_or(u32::MAX);
        body.extend_from_slice(&count.to_be_bytes());
        for (&res_id, rec) in &self.entries {
            body.extend_from_slice(&res_id.to_be_bytes());
            body.extend_from_slice(&rec.epoch.to_be_bytes());
            body.extend_from_slice(&rec.owner_node.to_be_bytes());
            body.extend_from_slice(&rec.lease_expires_ms.to_be_bytes());
        }
        let mut out = Vec::with_capacity(12 + body.len());
        out.extend_from_slice(b"SOWN");
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&fnv1a_32(&body).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// Decode a persisted ledger snapshot, rejecting corruption and trailing bytes.
    pub fn decode(buf: &[u8]) -> Result<Self, RpcV2Error> {
        let mut cur = Cursor::new(buf);
        let magic = cur.take_fixed::<4>()?;
        if &magic != b"SOWN" {
            return Err(RpcV2Error::CorruptFrame("bad ownership ledger magic"));
        }
        let len = cur.take_u32()? as usize;
        let expected_crc = cur.take_u32()?;
        let body = cur.take_exact(len)?;
        cur.finish("trailing bytes in ownership ledger")?;
        if fnv1a_32(body) != expected_crc {
            return Err(RpcV2Error::CorruptFrame("ownership ledger checksum mismatch"));
        }
        let mut bcur = Cursor::new(body);
        let count = bcur.take_u32()? as usize;
        if count > bcur.remaining() / 28 {
            return Err(RpcV2Error::CorruptFrame("ownership ledger count overflow"));
        }
        let mut entries = BTreeMap::new();
        for _ in 0..count {
            let res_id = bcur.take_u64()?;
            let epoch = bcur.take_u64()?;
            let owner_node = bcur.take_u32()?;
            let lease_expires_ms = bcur.take_u64()?;
            entries.insert(
                res_id,
                OwnershipRecord {
                    epoch,
                    owner_node,
                    lease_expires_ms,
                },
            );
        }
        bcur.finish("trailing bytes in ownership ledger body")?;
        Ok(Self { entries })
    }
}

/// Typed distributed RPC error covering lost links, schema drift, retries, and fencing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RpcV2Error {
    /// Network link broke, timed out, or reset.
    LinkLost {
        /// Whether bytes could have reached the server.
        stage: LinkStage,
        /// Short diagnostic detail.
        detail: String,
    },
    /// Request exceeded its propagated deadline.
    DeadlineExceeded {
        /// Propagated absolute deadline (unix ms).
        deadline_ms: u64,
        /// Observed clock time (unix ms).
        observed_ms: u64,
    },
    /// Caller or upstream hop cancelled this RPC.
    Cancelled,
    /// Sender and receiver major schema versions do not match.
    SchemaIncompatible {
        /// Local receiver schema version.
        local: SchemaVersion,
        /// Remote sender schema version.
        remote: SchemaVersion,
        /// Compatibility failure reason.
        reason: String,
    },
    /// Frame set one or more required feature bits not supported locally.
    UnknownRequiredFeature(u32),
    /// Reused idempotency key with a different canonical payload hash.
    IdempotencyConflict {
        /// Conflicting idempotency key.
        key: String,
    },
    /// Idempotency key fell outside the server's declared retention window.
    IdempotencyWindowExpired {
        /// Expired or pre-cutoff idempotency key.
        key: String,
    },
    /// Stale owner or non-monotonic epoch attempted an ownership-fenced operation.
    OwnershipFenced {
        /// Resource identifier.
        resource_id: u64,
        /// Expected authoritative epoch.
        expected_epoch: u64,
        /// Supplied epoch.
        got_epoch: u64,
        /// Authoritative owner node at failure time.
        owner: u32,
    },
    /// Bounded retry budget was exhausted before receiving a definitive reply.
    RetryExhausted {
        /// Total attempts performed.
        attempts: u32,
        /// Final transient error observed.
        last_error: Box<RpcV2Error>,
    },
    /// Client refused to retry a non-idempotent (or keyless write) RPC after possible send.
    NonIdempotentRetryRefused {
        /// RPC method name.
        method: String,
        /// Lifecycle stage where the failure occurred.
        stage: LinkStage,
    },
    /// Server concurrency cap reached (`503` backpressure shed).
    Overloaded,
    /// Malformed, truncated, oversized, or bad-checksum `SRP2` frame.
    CorruptFrame(&'static str),
    /// Protocol sequencing violation (e.g. out-of-order stream item).
    Protocol(String),
    /// Application-level error returned by a remote handler.
    Remote {
        /// Stable machine-readable code (e.g. `"400"`, `"422"`).
        code: String,
        /// Human-readable error message.
        message: String,
    },
    /// Cross-machine trace validation error.
    InconsistentTrace(String),
}

impl RpcV2Error {
    /// Stable machine-readable error code.
    pub fn code(&self) -> &str {
        match self {
            Self::LinkLost { .. } => "E_RPC2_LINK_LOST",
            Self::DeadlineExceeded { .. } => "E_RPC2_DEADLINE_EXCEEDED",
            Self::Cancelled => "E_RPC2_CANCELLED",
            Self::SchemaIncompatible { .. } => "E_RPC2_SCHEMA_INCOMPATIBLE",
            Self::UnknownRequiredFeature(_) => "E_RPC2_UNKNOWN_REQUIRED_FEATURE",
            Self::IdempotencyConflict { .. } => "E_RPC2_IDEMPOTENCY_CONFLICT",
            Self::IdempotencyWindowExpired { .. } => "E_RPC2_IDEMPOTENCY_EXPIRED",
            Self::OwnershipFenced { .. } => "E_RPC2_OWNERSHIP_FENCED",
            Self::RetryExhausted { .. } => "E_RPC2_RETRY_EXHAUSTED",
            Self::NonIdempotentRetryRefused { .. } => "E_RPC2_NON_IDEMPOTENT_RETRY_REFUSED",
            Self::Overloaded => "E_RPC2_OVERLOADED",
            Self::CorruptFrame(_) => "E_RPC2_CORRUPT_FRAME",
            Self::Protocol(_) => "E_RPC2_PROTOCOL",
            Self::Remote { code, .. } => code.as_str(),
            Self::InconsistentTrace(_) => "E_RPC2_INCONSISTENT_TRACE",
        }
    }

    /// True if this error class is inherently transient (ignoring idempotency safety).
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::LinkLost { .. } | Self::Overloaded | Self::CorruptFrame(_)
        )
    }

    /// Return failure stage for link-loss errors, if applicable.
    pub fn link_stage(&self) -> Option<LinkStage> {
        match self {
            Self::LinkLost { stage, .. } => Some(*stage),
            _ => None,
        }
    }
}

impl fmt::Display for RpcV2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LinkLost { stage, detail } => write!(f, "link lost ({stage:?}): {detail}"),
            Self::DeadlineExceeded {
                deadline_ms,
                observed_ms,
            } => write!(f, "deadline exceeded: deadline={deadline_ms} observed={observed_ms}"),
            Self::Cancelled => write!(f, "rpc cancelled"),
            Self::SchemaIncompatible {
                local,
                remote,
                reason,
            } => write!(f, "schema incompatible (local={local} remote={remote}): {reason}"),
            Self::UnknownRequiredFeature(bits) => {
                write!(f, "unknown required feature bits: 0x{bits:08x}")
            }
            Self::IdempotencyConflict { key } => write!(f, "idempotency conflict for key `{key}`"),
            Self::IdempotencyWindowExpired { key } => {
                write!(f, "idempotency window expired for key `{key}`")
            }
            Self::OwnershipFenced {
                resource_id,
                expected_epoch,
                got_epoch,
                owner,
            } => write!(
                f,
                "ownership fenced for resource {resource_id}: expected epoch {expected_epoch} (owner {owner}), got {got_epoch}"
            ),
            Self::RetryExhausted {
                attempts,
                last_error,
            } => write!(f, "retry exhausted after {attempts} attempts: {last_error}"),
            Self::NonIdempotentRetryRefused { method, stage } => write!(
                f,
                "refused to retry non-idempotent rpc `{method}` at stage {stage:?}"
            ),
            Self::Overloaded => write!(f, "server overloaded"),
            Self::CorruptFrame(msg) => write!(f, "corrupt SRP2 frame: {msg}"),
            Self::Protocol(msg) => write!(f, "protocol error: {msg}"),
            Self::Remote { code, message } => write!(f, "{code}: {message}"),
            Self::InconsistentTrace(msg) => write!(f, "inconsistent trace: {msg}"),
        }
    }
}

impl std::error::Error for RpcV2Error {}

/// Wire frame kinds carried by `SRP2`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    /// Single request frame.
    UnaryRequest = 1,
    /// Single response frame.
    UnaryResponse = 2,
    /// Opens a server-streaming RPC.
    StreamOpen = 3,
    /// Delivers one ordered item on an open stream.
    StreamItem = 4,
    /// Terminates a stream cleanly or with a typed error.
    StreamEnd = 5,
    /// Requests cancellation of an in-flight unary or streaming RPC.
    Cancel = 6,
}

impl FrameKind {
    /// Decode wire tag byte into [`FrameKind`].
    pub fn from_u8(v: u8) -> Result<Self, RpcV2Error> {
        match v {
            1 => Ok(Self::UnaryRequest),
            2 => Ok(Self::UnaryResponse),
            3 => Ok(Self::StreamOpen),
            4 => Ok(Self::StreamItem),
            5 => Ok(Self::StreamEnd),
            6 => Ok(Self::Cancel),
            _ => Err(RpcV2Error::CorruptFrame("unknown SRP2 frame kind")),
        }
    }
}

/// Decoded `SRP2` request (used for both unary requests and `StreamOpen`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcV2Request {
    /// Connection-scoped correlation identifier.
    pub request_id: u64,
    /// Optional feature and required feature flags.
    pub features: u32,
    /// Retry-safety classification declared by the caller.
    pub idempotency: IdempotencyClass,
    /// Propagated trace and span correlation.
    pub trace: TraceContext,
    /// Client creation timestamp (unix ms) used to detect retention-window compaction.
    pub created_at_ms: u64,
    /// Propagated absolute deadline (unix ms).
    pub deadline_ms: u64,
    /// Target capability method name.
    pub method: String,
    /// Optional idempotency key for safe write retries.
    pub idempotency_key: Option<String>,
    /// Optional explicit ownership transfer payload.
    pub ownership: Option<OwnershipTransfer>,
    /// Versioned TLV argument message.
    pub message: VersionedMessage,
}

impl RpcV2Request {
    /// Encode request payload (without outer `SRP2` frame header).
    pub fn encode_body(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(128 + self.method.len());
        out.extend_from_slice(&PROTOCOL_V2_VERSION.to_be_bytes());
        out.extend_from_slice(&self.request_id.to_be_bytes());
        out.extend_from_slice(&self.features.to_be_bytes());
        out.push(self.idempotency.to_u8());
        out.extend_from_slice(&self.trace.trace_id.to_be_bytes());
        out.extend_from_slice(&self.trace.span_id.to_be_bytes());
        out.extend_from_slice(&self.trace.parent_span_id.to_be_bytes());
        out.push(self.trace.flags);
        out.extend_from_slice(&self.created_at_ms.to_be_bytes());
        out.extend_from_slice(&self.deadline_ms.to_be_bytes());
        push_bytes(&mut out, self.method.as_bytes());
        push_opt_string(&mut out, self.idempotency_key.as_deref());
        match &self.ownership {
            Some(tx) => {
                out.push(1);
                push_bytes(&mut out, &tx.encode());
            }
            None => out.push(0),
        }
        push_bytes(&mut out, &self.message.encode());
        out
    }

    /// Decode request body with strict length and trailing-byte checks.
    pub fn decode_body(buf: &[u8]) -> Result<Self, RpcV2Error> {
        let mut cur = Cursor::new(buf);
        let proto = cur.take_u16()?;
        if proto != PROTOCOL_V2_VERSION {
            return Err(RpcV2Error::CorruptFrame("unsupported SRP2 request version"));
        }
        let request_id = cur.take_u64()?;
        let features = cur.take_u32()?;
        let idempotency = IdempotencyClass::from_u8(cur.take_u8()?)?;
        let trace_id = cur.take_u128()?;
        let span_id = cur.take_u64()?;
        let parent_span_id = cur.take_u64()?;
        let flags = cur.take_u8()?;
        let created_at_ms = cur.take_u64()?;
        let deadline_ms = cur.take_u64()?;
        let method = cur.take_string("non-UTF8 method")?;
        let idempotency_key = cur.take_opt_string("non-UTF8 idempotency key")?;
        let ownership = match cur.take_u8()? {
            0 => None,
            1 => Some(OwnershipTransfer::decode(cur.take_bytes()?)?),
            _ => return Err(RpcV2Error::CorruptFrame("invalid ownership presence tag")),
        };
        let message = VersionedMessage::decode(cur.take_bytes()?)?;
        cur.finish("trailing bytes in RpcV2Request")?;
        Ok(Self {
            request_id,
            features,
            idempotency,
            trace: TraceContext {
                trace_id,
                span_id,
                parent_span_id,
                flags,
            },
            created_at_ms,
            deadline_ms,
            method,
            idempotency_key,
            ownership,
            message,
        })
    }
}

/// Decoded `SRP2` unary response (or terminal error carried on `StreamEnd`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcV2Response {
    /// Matching correlation identifier.
    pub request_id: u64,
    /// Responder's schema version.
    pub server_version: SchemaVersion,
    /// True if served from the durable idempotency reply cache without re-executing.
    pub replayed: bool,
    /// Typed response payload or error.
    pub result: Result<VersionedMessage, RpcV2Error>,
}

impl RpcV2Response {
    /// Encode response body (without outer `SRP2` frame header).
    pub fn encode_body(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&PROTOCOL_V2_VERSION.to_be_bytes());
        out.extend_from_slice(&self.request_id.to_be_bytes());
        out.extend_from_slice(&self.server_version.major.to_be_bytes());
        out.extend_from_slice(&self.server_version.minor.to_be_bytes());
        out.push(u8::from(self.replayed));
        match &self.result {
            Ok(msg) => {
                out.push(0);
                push_bytes(&mut out, &msg.encode());
            }
            Err(err) => {
                out.push(1);
                encode_wire_error(&mut out, err);
            }
        }
        out
    }

    /// Decode response body with strict trailing-byte checks.
    pub fn decode_body(buf: &[u8]) -> Result<Self, RpcV2Error> {
        let mut cur = Cursor::new(buf);
        let proto = cur.take_u16()?;
        if proto != PROTOCOL_V2_VERSION {
            return Err(RpcV2Error::CorruptFrame("unsupported SRP2 response version"));
        }
        let request_id = cur.take_u64()?;
        let server_version = SchemaVersion::new(cur.take_u16()?, cur.take_u16()?);
        let replayed = match cur.take_u8()? {
            0 => false,
            1 => true,
            _ => return Err(RpcV2Error::CorruptFrame("invalid replayed flag")),
        };
        let result = match cur.take_u8()? {
            0 => Ok(VersionedMessage::decode(cur.take_bytes()?)?),
            1 => Err(decode_wire_error(&mut cur)?),
            _ => return Err(RpcV2Error::CorruptFrame("invalid response result tag")),
        };
        cur.finish("trailing bytes in RpcV2Response")?;
        Ok(Self {
            request_id,
            server_version,
            replayed,
            result,
        })
    }
}

/// Ordered item frame or terminal frame on a streaming `SRP2` RPC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamFrame {
    /// Correlation identifier of the stream.
    pub request_id: u64,
    /// Monotonic sequence number starting at `0`.
    pub seq: u64,
    /// Payload message for `StreamItem`, or `None` for clean `StreamEnd`.
    pub item: Option<VersionedMessage>,
    /// Terminal error for failed `StreamEnd`.
    pub error: Option<RpcV2Error>,
}

impl StreamFrame {
    /// Encode stream frame body.
    pub fn encode_body(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(48);
        out.extend_from_slice(&self.request_id.to_be_bytes());
        out.extend_from_slice(&self.seq.to_be_bytes());
        match (&self.item, &self.error) {
            (Some(msg), None) => {
                out.push(1);
                push_bytes(&mut out, &msg.encode());
            }
            (None, Some(err)) => {
                out.push(2);
                encode_wire_error(&mut out, err);
            }
            _ => out.push(0),
        }
        out
    }

    /// Decode stream frame body.
    pub fn decode_body(buf: &[u8]) -> Result<Self, RpcV2Error> {
        let mut cur = Cursor::new(buf);
        let request_id = cur.take_u64()?;
        let seq = cur.take_u64()?;
        let (item, error) = match cur.take_u8()? {
            0 => (None, None),
            1 => (Some(VersionedMessage::decode(cur.take_bytes()?)?), None),
            2 => (None, Some(decode_wire_error(&mut cur)?)),
            _ => return Err(RpcV2Error::CorruptFrame("invalid stream frame tag")),
        };
        cur.finish("trailing bytes in StreamFrame")?;
        Ok(Self {
            request_id,
            seq,
            item,
            error,
        })
    }
}

/// Encode a `Cancel` frame body targeting `request_id`.
pub fn encode_cancel_body(request_id: u64) -> [u8; 8] {
    request_id.to_be_bytes()
}

/// Decode a `Cancel` frame body.
pub fn decode_cancel_body(buf: &[u8]) -> Result<u64, RpcV2Error> {
    let bytes: [u8; 8] = buf
        .try_into()
        .map_err(|_| RpcV2Error::CorruptFrame("cancel frame must be 8 bytes"))?;
    Ok(u64::from_be_bytes(bytes))
}

/// Encode a complete outer `SRP2` wire frame including magic, length, and FNV-1a checksum.
pub fn encode_frame(kind: FrameKind, body: &[u8]) -> Result<Vec<u8>, RpcV2Error> {
    let total_body = body.len().checked_add(1).ok_or(RpcV2Error::CorruptFrame("frame overflow"))?;
    if total_body > MAX_FRAME_BYTES {
        return Err(RpcV2Error::CorruptFrame("SRP2 frame exceeds MAX_FRAME_BYTES"));
    }
    let mut framed_body = Vec::with_capacity(total_body);
    framed_body.push(kind as u8);
    framed_body.extend_from_slice(body);
    let crc = fnv1a_32(&framed_body);
    let mut out = Vec::with_capacity(12 + total_body);
    out.extend_from_slice(&PROTOCOL_V2_MAGIC);
    out.extend_from_slice(&(total_body as u32).to_be_bytes());
    out.extend_from_slice(&crc.to_be_bytes());
    out.extend_from_slice(&framed_body);
    Ok(out)
}

/// Write one outer `SRP2` frame to a blocking stream.
pub fn write_frame<W: Write>(writer: &mut W, kind: FrameKind, body: &[u8]) -> Result<(), RpcV2Error> {
    let wire = encode_frame(kind, body)?;
    writer.write_all(&wire).map_err(|e| RpcV2Error::LinkLost {
        stage: LinkStage::InFlightOrAfterCommit,
        detail: format!("write failed: {e}"),
    })?;
    writer.flush().map_err(|e| RpcV2Error::LinkLost {
        stage: LinkStage::InFlightOrAfterCommit,
        detail: format!("flush failed: {e}"),
    })
}

/// Outcome of polling for one outer `SRP2` frame without losing timeout classification.
pub(crate) enum FramePoll {
    Frame(FrameKind, Vec<u8>),
    Eof,
    WouldBlock,
}

/// Poll for one outer `SRP2` frame, preserving `WouldBlock`/`TimedOut` structurally across OSes
/// (including Linux `EAGAIN`, `os error 11`).
pub(crate) fn read_frame_poll<R: Read>(
    reader: &mut R,
    io_deadline: Option<Instant>,
    rpc_deadline: Option<Deadline>,
    cancel: Option<&CancellationToken>,
) -> Result<FramePoll, RpcV2Error> {
    let mut first = [0u8; 1];
    loop {
        match reader.read(&mut first) {
            Ok(0) => return Ok(FramePoll::Eof),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                return Ok(FramePoll::WouldBlock);
            }
            Err(e) => {
                return Err(RpcV2Error::LinkLost {
                    stage: LinkStage::InFlightOrAfterCommit,
                    detail: format!("read header failed: {e}"),
                });
            }
        }
    }
    let mut header = [0u8; 12];
    header[0] = first[0];
    read_exact_until(reader, &mut header[1..], io_deadline, rpc_deadline, cancel)?;
    if header[0..4] != PROTOCOL_V2_MAGIC {
        return Err(RpcV2Error::CorruptFrame("bad SRP2 magic"));
    }
    let body_len = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if body_len == 0 || body_len > MAX_FRAME_BYTES {
        return Err(RpcV2Error::CorruptFrame("SRP2 body length out of bounds"));
    }
    let expected_crc = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);
    let mut framed_body = vec![0u8; body_len];
    read_exact_until(reader, &mut framed_body, io_deadline, rpc_deadline, cancel)?;
    if fnv1a_32(&framed_body) != expected_crc {
        return Err(RpcV2Error::CorruptFrame("SRP2 frame checksum mismatch"));
    }
    let kind = FrameKind::from_u8(framed_body[0])?;
    framed_body.remove(0);
    Ok(FramePoll::Frame(kind, framed_body))
}

/// Read and checksum-verify one outer `SRP2` frame from a blocking stream.
///
/// Returns `Ok(None)` on a clean EOF before any header byte arrives.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Option<(FrameKind, Vec<u8>)>, RpcV2Error> {
    match read_frame_poll(reader, None, None, None)? {
        FramePoll::Frame(k, b) => Ok(Some((k, b))),
        FramePoll::Eof => Ok(None),
        FramePoll::WouldBlock => Err(RpcV2Error::LinkLost {
            stage: LinkStage::InFlightOrAfterCommit,
            detail: "read timed out".into(),
        }),
    }
}

fn read_exact_until<R: Read>(
    reader: &mut R,
    mut dst: &mut [u8],
    io_deadline: Option<Instant>,
    rpc_deadline: Option<Deadline>,
    cancel: Option<&CancellationToken>,
) -> Result<(), RpcV2Error> {
    while !dst.is_empty() {
        match reader.read(dst) {
            Ok(0) => {
                return Err(RpcV2Error::LinkLost {
                    stage: LinkStage::InFlightOrAfterCommit,
                    detail: "unexpected EOF mid-frame".into(),
                });
            }
            Ok(n) => {
                let tmp = dst;
                dst = &mut tmp[n..];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                if cancel.is_some_and(CancellationToken::is_cancelled) {
                    return Err(RpcV2Error::Cancelled);
                }
                if let Some(dl) = rpc_deadline {
                    let now = now_unix_ms();
                    if dl.is_expired(now) {
                        return Err(RpcV2Error::DeadlineExceeded {
                            deadline_ms: dl.deadline_ms,
                            observed_ms: now,
                        });
                    }
                }
                if io_deadline.is_some_and(|d| Instant::now() >= d) {
                    return Err(RpcV2Error::LinkLost {
                        stage: LinkStage::InFlightOrAfterCommit,
                        detail: "read io_timeout exceeded mid-frame".into(),
                    });
                }
                continue;
            }
            Err(e) => {
                return Err(RpcV2Error::LinkLost {
                    stage: LinkStage::InFlightOrAfterCommit,
                    detail: format!("read failed: {e}"),
                });
            }
        }
    }
    Ok(())
}

/// Read raw outer `SRP2` wire bytes (header + body) without discarding the header.
///
/// Used by the TCP fault proxy to forward, delay, duplicate, reorder, or corrupt frames.
pub fn read_raw_frame<R: Read>(reader: &mut R) -> Result<Option<(FrameKind, Vec<u8>)>, RpcV2Error> {
    let mut first = [0u8; 1];
    loop {
        match reader.read(&mut first) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(RpcV2Error::LinkLost {
                    stage: LinkStage::InFlightOrAfterCommit,
                    detail: format!("proxy read failed: {e}"),
                });
            }
        }
    }
    let mut header = [0u8; 12];
    header[0] = first[0];
    read_exact_retry(reader, &mut header[1..])?;
    if header[0..4] != PROTOCOL_V2_MAGIC {
        return Err(RpcV2Error::CorruptFrame("bad SRP2 magic in proxy"));
    }
    let body_len = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if body_len == 0 || body_len > MAX_FRAME_BYTES {
        return Err(RpcV2Error::CorruptFrame("SRP2 body length out of bounds in proxy"));
    }
    let mut wire = Vec::with_capacity(12 + body_len);
    wire.extend_from_slice(&header);
    wire.resize(12 + body_len, 0);
    read_exact_retry(reader, &mut wire[12..])?;
    let kind = FrameKind::from_u8(wire[12])?;
    Ok(Some((kind, wire)))
}

fn read_exact_retry<R: Read>(reader: &mut R, mut dst: &mut [u8]) -> Result<(), RpcV2Error> {
    while !dst.is_empty() {
        match reader.read(dst) {
            Ok(0) => {
                return Err(RpcV2Error::LinkLost {
                    stage: LinkStage::InFlightOrAfterCommit,
                    detail: "unexpected EOF mid-frame".into(),
                });
            }
            Ok(n) => {
                let tmp = dst;
                dst = &mut tmp[n..];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(RpcV2Error::LinkLost {
                    stage: LinkStage::InFlightOrAfterCommit,
                    detail: format!("read failed: {e}"),
                });
            }
        }
    }
    Ok(())
}

fn encode_wire_error(out: &mut Vec<u8>, err: &RpcV2Error) {
    match err {
        RpcV2Error::DeadlineExceeded {
            deadline_ms,
            observed_ms,
        } => {
            out.push(1);
            out.extend_from_slice(&deadline_ms.to_be_bytes());
            out.extend_from_slice(&observed_ms.to_be_bytes());
        }
        RpcV2Error::Cancelled => out.push(2),
        RpcV2Error::SchemaIncompatible {
            local,
            remote,
            reason,
        } => {
            out.push(3);
            out.extend_from_slice(&local.major.to_be_bytes());
            out.extend_from_slice(&local.minor.to_be_bytes());
            out.extend_from_slice(&remote.major.to_be_bytes());
            out.extend_from_slice(&remote.minor.to_be_bytes());
            push_bytes(out, reason.as_bytes());
        }
        RpcV2Error::UnknownRequiredFeature(bits) => {
            out.push(4);
            out.extend_from_slice(&bits.to_be_bytes());
        }
        RpcV2Error::IdempotencyConflict { key } => {
            out.push(5);
            push_bytes(out, key.as_bytes());
        }
        RpcV2Error::IdempotencyWindowExpired { key } => {
            out.push(6);
            push_bytes(out, key.as_bytes());
        }
        RpcV2Error::OwnershipFenced {
            resource_id,
            expected_epoch,
            got_epoch,
            owner,
        } => {
            out.push(7);
            out.extend_from_slice(&resource_id.to_be_bytes());
            out.extend_from_slice(&expected_epoch.to_be_bytes());
            out.extend_from_slice(&got_epoch.to_be_bytes());
            out.extend_from_slice(&owner.to_be_bytes());
        }
        RpcV2Error::Overloaded => out.push(8),
        RpcV2Error::CorruptFrame(msg) => {
            out.push(9);
            push_bytes(out, msg.as_bytes());
        }
        other => {
            out.push(10);
            push_bytes(out, other.code().as_bytes());
            push_bytes(out, other.to_string().as_bytes());
        }
    }
}

fn decode_wire_error(cur: &mut Cursor<'_>) -> Result<RpcV2Error, RpcV2Error> {
    match cur.take_u8()? {
        1 => Ok(RpcV2Error::DeadlineExceeded {
            deadline_ms: cur.take_u64()?,
            observed_ms: cur.take_u64()?,
        }),
        2 => Ok(RpcV2Error::Cancelled),
        3 => Ok(RpcV2Error::SchemaIncompatible {
            local: SchemaVersion::new(cur.take_u16()?, cur.take_u16()?),
            remote: SchemaVersion::new(cur.take_u16()?, cur.take_u16()?),
            reason: cur.take_string("non-UTF8 schema error")?,
        }),
        4 => Ok(RpcV2Error::UnknownRequiredFeature(cur.take_u32()?)),
        5 => Ok(RpcV2Error::IdempotencyConflict {
            key: cur.take_string("non-UTF8 idempotency conflict key")?,
        }),
        6 => Ok(RpcV2Error::IdempotencyWindowExpired {
            key: cur.take_string("non-UTF8 expired idempotency key")?,
        }),
        7 => Ok(RpcV2Error::OwnershipFenced {
            resource_id: cur.take_u64()?,
            expected_epoch: cur.take_u64()?,
            got_epoch: cur.take_u64()?,
            owner: cur.take_u32()?,
        }),
        8 => Ok(RpcV2Error::Overloaded),
        9 => {
            let _ = cur.take_string("non-UTF8 corrupt frame detail")?;
            Ok(RpcV2Error::CorruptFrame("remote reported corrupt frame"))
        }
        10 => Ok(RpcV2Error::Remote {
            code: cur.take_string("non-UTF8 remote error code")?,
            message: cur.take_string("non-UTF8 remote error message")?,
        }),
        _ => Err(RpcV2Error::CorruptFrame("unknown wire error tag")),
    }
}

pub(crate) fn push_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

pub(crate) fn push_opt_string(out: &mut Vec<u8>, s: Option<&str>) {
    match s {
        Some(v) => {
            out.push(1);
            push_bytes(out, v.as_bytes());
        }
        None => out.push(0),
    }
}

pub(crate) struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    pub(crate) fn take_exact(&mut self, len: usize) -> Result<&'a [u8], RpcV2Error> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(RpcV2Error::CorruptFrame("cursor length overflow"))?;
        if end > self.buf.len() {
            return Err(RpcV2Error::CorruptFrame("truncated SRP2 field"));
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    pub(crate) fn take_fixed<const N: usize>(&mut self) -> Result<[u8; N], RpcV2Error> {
        let slice = self.take_exact(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    pub(crate) fn take_u8(&mut self) -> Result<u8, RpcV2Error> {
        Ok(self.take_fixed::<1>()?[0])
    }

    pub(crate) fn take_u16(&mut self) -> Result<u16, RpcV2Error> {
        Ok(u16::from_be_bytes(self.take_fixed::<2>()?))
    }

    pub(crate) fn take_u32(&mut self) -> Result<u32, RpcV2Error> {
        Ok(u32::from_be_bytes(self.take_fixed::<4>()?))
    }

    pub(crate) fn take_u64(&mut self) -> Result<u64, RpcV2Error> {
        Ok(u64::from_be_bytes(self.take_fixed::<8>()?))
    }

    pub(crate) fn take_u128(&mut self) -> Result<u128, RpcV2Error> {
        Ok(u128::from_be_bytes(self.take_fixed::<16>()?))
    }

    pub(crate) fn take_bytes(&mut self) -> Result<&'a [u8], RpcV2Error> {
        let len = self.take_u32()? as usize;
        self.take_exact(len)
    }

    pub(crate) fn take_string(&mut self, err: &'static str) -> Result<String, RpcV2Error> {
        String::from_utf8(self.take_bytes()?.to_vec()).map_err(|_| RpcV2Error::CorruptFrame(err))
    }

    pub(crate) fn take_opt_string(&mut self, err: &'static str) -> Result<Option<String>, RpcV2Error> {
        match self.take_u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.take_string(err)?)),
            _ => Err(RpcV2Error::CorruptFrame("invalid optional string tag")),
        }
    }

    pub(crate) fn finish(&self, err: &'static str) -> Result<(), RpcV2Error> {
        if self.pos != self.buf.len() {
            return Err(RpcV2Error::CorruptFrame(err));
        }
        Ok(())
    }
}
