//! Strict decoder bridging native C11 `SLMMCRR1` per-core sync dumps into
//! validated, SHA-256-checksummed `SLMMCR01` [`MulticoreArchive`] values, plus
//! sidecar metadata loading (`trusted_symbols`, `trusted_manifest`, `external_inputs`)
//! and stateful synchronization replay verification.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use crate::error::ReplayError;
use crate::mini_json::{hex_decode, hex_encode, Json};

use super::codec::validate_archive;
use super::replay::ReplayScheduler;
use super::trusted::TrustedSyncManifest;
use super::{
    CoreStream, CoverageState, ExternalInput, MulticoreArchive, MulticoreHeader, ReplayMismatch,
    ReplayVerdict, RunOutcome, SyncEvent, SyncKind, SyncOutcome, MAX_CORES, MAX_EVENTS_PER_CORE,
    MAX_EXTERNAL_INPUTS, MAX_PAYLOAD_BYTES, MAX_TOTAL_EVENTS, MAX_TRUSTED_DECLS,
};

/// Binary magic header emitted by C11 `slime_mcr_encode_raw`.
pub const SLMMCRR1_MAGIC: &[u8; 8] = b"SLMMCRR1";
/// Current `SLMMCRR1` format version.
pub const SLMMCRR1_VERSION: u16 = 1;
/// Maximum symbol ID representable in `SLMMCRR1`'s 16-bit `meta` slot (`1..=0xffff`).
pub const SLMMCRR1_MAX_TRUSTED_SYM_ID: usize = u16::MAX as usize;

/// Companion metadata paired with a raw `SLMMCRR1` dump (`<path>.syms`,
/// `<path>.manifest.tsv`, and `<path>.ext.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeMcrMetadata {
    pub trusted_symbols: Vec<String>,
    pub trusted_manifest: TrustedSyncManifest,
    pub external_inputs: Vec<ExternalInput>,
}

/// Parses a plain UTF-8 newline-delimited 1-based trusted symbol table sidecar
/// (`<SLIME_MCR_OUT>.syms`: line 1 = ID 1, line 2 = ID 2, ...).
/// Rejects empty entries, duplicates, embedded NUL/CR, and tables exceeding
/// `MAX_TRUSTED_DECLS` or `SLMMCRR1_MAX_TRUSTED_SYM_ID`.
pub fn parse_trusted_symbols_sidecar(text: &str) -> Result<Vec<String>, ReplayError> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let trimmed = text.strip_suffix('\n').unwrap_or(text);
    let mut syms = Vec::new();
    let mut seen = BTreeSet::new();
    for (idx, line) in trimmed.split('\n').enumerate() {
        if line.is_empty() || line.contains('\r') || line.contains('\0') {
            return Err(ReplayError::InvalidTape {
                reason: format!("invalid trusted symbol sidecar entry at line {}", idx + 1),
            });
        }
        if syms.len() >= MAX_TRUSTED_DECLS || syms.len() >= SLMMCRR1_MAX_TRUSTED_SYM_ID {
            return Err(ReplayError::InvalidTape {
                reason: format!(
                    "trusted symbol sidecar exceeds limit ({})",
                    MAX_TRUSTED_DECLS.min(SLMMCRR1_MAX_TRUSTED_SYM_ID)
                ),
            });
        }
        if !seen.insert(line) {
            return Err(ReplayError::InvalidTape {
                reason: format!("duplicate trusted symbol `{line}` at line {}", idx + 1),
            });
        }
        syms.push(line.to_owned());
    }
    Ok(syms)
}

/// Encodes `external_inputs` into a strict JSON sidecar (`<path>.ext.json`).
pub fn encode_native_mcr_external_inputs_json(
    inputs: &[ExternalInput],
) -> Result<String, ReplayError> {
    if inputs.len() > MAX_EXTERNAL_INPUTS {
        return Err(ReplayError::InvalidTape {
            reason: "external_inputs exceeds MAX_EXTERNAL_INPUTS".to_owned(),
        });
    }
    let mut arr = Vec::with_capacity(inputs.len());
    for inp in inputs {
        if inp.payload.len() > MAX_PAYLOAD_BYTES {
            return Err(ReplayError::InvalidTape {
                reason: "external input payload exceeds MAX_PAYLOAD_BYTES".to_owned(),
            });
        }
        arr.push(Json::obj([
            ("seq", Json::Uint(inp.seq)),
            ("resource_id", Json::Uint(u64::from(inp.resource_id))),
            ("kind", Json::s(&inp.kind)),
            ("payload_hex", Json::s(hex_encode(&inp.payload))),
            ("redacted", Json::Bool(inp.redacted)),
        ]));
    }
    Ok(Json::obj([("external_inputs", Json::Arr(arr))]).to_compact())
}

/// Decodes a strict JSON external-inputs sidecar (`<path>.ext.json`).
pub fn decode_native_mcr_external_inputs_json(text: &str) -> Result<Vec<ExternalInput>, ReplayError> {
    let root = crate::mini_json::parse(text).map_err(|e| ReplayError::InvalidTape {
        reason: format!("invalid external_inputs JSON sidecar: {e}"),
    })?;
    let arr = root
        .get("external_inputs")
        .and_then(Json::as_arr)
        .ok_or_else(|| ReplayError::InvalidTape {
            reason: "external_inputs sidecar missing `external_inputs` array".to_owned(),
        })?;
    if arr.len() > MAX_EXTERNAL_INPUTS {
        return Err(ReplayError::InvalidTape {
            reason: "external_inputs sidecar exceeds MAX_EXTERNAL_INPUTS".to_owned(),
        });
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let seq = item
            .get("seq")
            .and_then(Json::as_u64)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: "external input missing `seq`".to_owned(),
            })?;
        let res_u64 = item
            .get("resource_id")
            .and_then(Json::as_u64)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: "external input missing `resource_id`".to_owned(),
            })?;
        let resource_id = u32::try_from(res_u64).map_err(|_| ReplayError::InvalidTape {
            reason: format!("external input resource_id {res_u64} overflows u32"),
        })?;
        let kind = item
            .get("kind")
            .and_then(Json::as_str)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: "external input missing `kind`".to_owned(),
            })?
            .to_owned();
        let hex = item
            .get("payload_hex")
            .and_then(Json::as_str)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: "external input missing `payload_hex`".to_owned(),
            })?;
        let payload = hex_decode(hex).map_err(|e| ReplayError::InvalidTape {
            reason: format!("external input invalid payload_hex: {e}"),
        })?;
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(ReplayError::InvalidTape {
                reason: "external input payload exceeds MAX_PAYLOAD_BYTES".to_owned(),
            });
        }
        let redacted = item
            .get("redacted")
            .and_then(Json::as_bool)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: "external input missing `redacted`".to_owned(),
            })?;
        out.push(ExternalInput {
            seq,
            resource_id,
            kind,
            payload,
            redacted,
        });
    }
    Ok(out)
}

struct RawCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> RawCursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ReplayError> {
        let end = self.pos.checked_add(n).ok_or_else(|| ReplayError::InvalidTape {
            reason: "SLMMCRR1 cursor overflow".to_owned(),
        })?;
        if end > self.bytes.len() {
            return Err(ReplayError::InvalidTape {
                reason: format!("truncated SLMMCRR1 dump at offset {} (need {n} bytes)", self.pos),
            });
        }
        let s = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn u16(&mut self) -> Result<u16, ReplayError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, ReplayError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, ReplayError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

/// Decodes a C11 `SLMMCRR1` raw dump from `slime_mcr_encode_raw` into a validated
/// [`MulticoreArchive`]. Any ring overflow or out-of-range drop promotes `header.coverage`
/// to [`CoverageState::Dropped`] so replay strictly reports `Inconclusive`.
pub fn decode_native_mcr_raw(
    bytes: &[u8],
    header: MulticoreHeader,
    expected_outcome: RunOutcome,
) -> Result<MulticoreArchive, ReplayError> {
    decode_native_mcr_raw_with_metadata(
        bytes,
        header,
        expected_outcome,
        NativeMcrMetadata::default(),
    )
}

/// Decodes a C11 `SLMMCRR1` raw dump together with its companion trusted symbol table,
/// trusted sync-order manifest, and external input payloads.
pub fn decode_native_mcr_raw_with_metadata(
    bytes: &[u8],
    mut header: MulticoreHeader,
    expected_outcome: RunOutcome,
    metadata: NativeMcrMetadata,
) -> Result<MulticoreArchive, ReplayError> {
    let mut c = RawCursor { bytes, pos: 0 };
    if c.take(8)? != SLMMCRR1_MAGIC {
        return Err(ReplayError::InvalidTape {
            reason: "invalid SLMMCRR1 magic header".to_owned(),
        });
    }
    let version = c.u16()?;
    if version != SLMMCRR1_VERSION {
        return Err(ReplayError::InvalidTape {
            reason: format!("unsupported SLMMCRR1 version {version}"),
        });
    }
    let core_count = c.u32()? as usize;
    if core_count == 0 || core_count > MAX_CORES {
        return Err(ReplayError::InvalidTape {
            reason: format!("invalid SLMMCRR1 core_count {core_count}"),
        });
    }
    let dropped_overflow = c.u64()?;
    let remaining_for_cores = c.bytes.len().saturating_sub(c.pos);
    if core_count > remaining_for_cores / 16 {
        return Err(ReplayError::InvalidTape {
            reason: format!("SLMMCRR1 core_count {core_count} exceeds remaining bytes"),
        });
    }

    let mut core_streams = Vec::with_capacity(core_count);
    let mut total_events = 0usize;
    let mut total_dropped = dropped_overflow;
    for _ in 0..core_count {
        let core_id = c.u32()?;
        let dropped = c.u64()?;
        let count = c.u32()? as usize;
        if count > MAX_EVENTS_PER_CORE {
            return Err(ReplayError::InvalidTape {
                reason: format!("SLMMCRR1 core {core_id} count {count} exceeds MAX_EVENTS_PER_CORE"),
            });
        }
        let rem = c.bytes.len().saturating_sub(c.pos);
        if count > rem / 64 {
            return Err(ReplayError::InvalidTape {
                reason: format!("SLMMCRR1 core {core_id} count {count} exceeds remaining bytes"),
            });
        }
        total_events = total_events
            .checked_add(count)
            .filter(|&n| n <= MAX_TOTAL_EVENTS)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: "SLMMCRR1 total events exceed MAX_TOTAL_EVENTS".to_owned(),
            })?;
        total_dropped = total_dropped.saturating_add(dropped);

        let mut events = Vec::with_capacity(count);
        for _ in 0..count {
            let core_seq = c.u64()?;
            let resource_seq = c.u64()?;
            let msg_id = c.u64()?;
            let value = c.u64()?;
            let outcome_data = c.u64()?;
            let dep_seq_raw = c.u64()?;
            let dep_core_raw = c.u32()?;
            let resource_id = c.u32()?;
            let task_id = c.u32()?;
            let meta = c.u32()?;
            let trusted_sym_id = meta & 0xffff;
            let kind_raw = ((meta >> 16) & 0xff) as u8;
            let outcome_tag = ((meta >> 24) & 0x7f) as u8;
            let has_dep = (meta >> 31) != 0;
            let kind = SyncKind::from_u8(kind_raw).ok_or_else(|| ReplayError::InvalidTape {
                reason: format!("invalid SLMMCRR1 SyncKind {kind_raw}"),
            })?;
            let outcome = SyncOutcome::decode_parts(outcome_tag, outcome_data)?;
            let (dep_core, dep_seq) = if has_dep {
                (Some(dep_core_raw), Some(dep_seq_raw))
            } else {
                (None, None)
            };
            events.push(SyncEvent {
                core_id,
                core_seq,
                resource_seq,
                task_id,
                resource_id,
                kind,
                outcome,
                msg_id,
                value,
                dep_core,
                dep_seq,
                trusted_sym_id,
            });
        }
        core_streams.push(CoreStream {
            core_id,
            events,
            dropped_events: dropped,
        });
    }
    if c.pos != c.bytes.len() {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "trailing bytes in SLMMCRR1 dump ({} unread)",
                c.bytes.len() - c.pos
            ),
        });
    }
    header.recorded_cores = core_count as u32;
    if total_dropped > 0 {
        header.coverage = CoverageState::Dropped {
            dropped_events: total_dropped,
            reason: "native per-core SLMMCR01 ring overflow".to_owned(),
        };
    }
    let archive = MulticoreArchive {
        header,
        core_streams,
        trusted_symbols: metadata.trusted_symbols,
        trusted_manifest: metadata.trusted_manifest,
        external_inputs: metadata.external_inputs,
        expected_outcome,
    };
    validate_archive(&archive)?;
    Ok(archive)
}

/// Loads a raw `SLMMCRR1` dump from `mcr_path` along with optional companion sidecars:
/// - `<mcr_path>.syms` (newline-delimited 1-based trusted symbol table)
/// - `<mcr_path>.manifest.tsv` (`TrustedSyncManifest::parse_tsv`)
/// - `<mcr_path>.ext.json` (`decode_native_mcr_external_inputs_json`)
pub fn decode_native_mcr_from_paths(
    mcr_path: &Path,
    header: MulticoreHeader,
    expected_outcome: RunOutcome,
) -> Result<MulticoreArchive, ReplayError> {
    let raw = fs::read(mcr_path).map_err(|e| ReplayError::InvalidTape {
        reason: format!("failed to read `{}`: {e}", mcr_path.display()),
    })?;
    let mut metadata = NativeMcrMetadata::default();
    let syms_path = sidecar_path(mcr_path, ".syms");
    if syms_path.exists() {
        let text = fs::read_to_string(&syms_path).map_err(|e| ReplayError::InvalidTape {
            reason: format!("failed to read `{}`: {e}", syms_path.display()),
        })?;
        metadata.trusted_symbols = parse_trusted_symbols_sidecar(&text)?;
    }
    let manifest_path = sidecar_path(mcr_path, ".manifest.tsv");
    if manifest_path.exists() {
        let text = fs::read_to_string(&manifest_path).map_err(|e| ReplayError::InvalidTape {
            reason: format!("failed to read `{}`: {e}", manifest_path.display()),
        })?;
        metadata.trusted_manifest = TrustedSyncManifest::parse_tsv(&text)?;
    }
    let ext_path = sidecar_path(mcr_path, ".ext.json");
    if ext_path.exists() {
        let text = fs::read_to_string(&ext_path).map_err(|e| ReplayError::InvalidTape {
            reason: format!("failed to read `{}`: {e}", ext_path.display()),
        })?;
        metadata.external_inputs = decode_native_mcr_external_inputs_json(&text)?;
    }
    decode_native_mcr_raw_with_metadata(&raw, header, expected_outcome, metadata)
}

fn sidecar_path(base: &Path, suffix: &str) -> std::path::PathBuf {
    let mut s = base.as_os_str().to_os_string();
    s.push(suffix);
    std::path::PathBuf::from(s)
}

#[derive(Default)]
struct NativeSyncState {
    lock_owners: BTreeMap<u32, u32>,
    closed_channels: BTreeSet<u32>,
    sent_messages: BTreeMap<(u32, u64), u64>,
    atomic_values: BTreeMap<u32, u64>,
    barrier_epochs: BTreeMap<u32, u64>,
    last_clock: BTreeMap<(u32, u32), u64>,
    ext_by_res_seq: BTreeMap<(u32, u64), u64>,
}

fn mismatch_for(ev: &SyncEvent, field: &str, expected: String, actual: String, detail: &str) -> ReplayMismatch {
    ReplayMismatch {
        core_id: ev.core_id,
        core_seq: ev.core_seq,
        resource_id: ev.resource_id,
        resource_seq: ev.resource_seq,
        field: field.to_owned(),
        expected,
        actual,
        detail: detail.to_owned(),
    }
}

/// Computes the canonical 64-bit little-endian prefix of SHA-256 over an external input payload.
pub fn external_input_digest64(payload: &[u8]) -> u64 {
    let h = crate::identity::sha256(payload);
    u64::from_le_bytes([h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]])
}

impl NativeSyncState {
    fn from_archive(archive: &MulticoreArchive) -> Self {
        let mut st = Self::default();
        for inp in &archive.external_inputs {
            st.ext_by_res_seq
                .insert((inp.resource_id, inp.seq), external_input_digest64(&inp.payload));
        }
        st
    }

    fn apply_event(
        &mut self,
        archive: &MulticoreArchive,
        ev: &SyncEvent,
    ) -> Result<(), ReplayMismatch> {
        match ev.kind {
            SyncKind::LockAcquire | SyncKind::LockTryAcquire => {
                if ev.outcome == SyncOutcome::Ok {
                    if let Some(&holder) = self.lock_owners.get(&ev.resource_id) {
                        return Err(mismatch_for(
                            ev,
                            "lock_owner",
                            "unlocked".to_owned(),
                            format!("held by task {holder}"),
                            "lock acquired while already held",
                        ));
                    }
                    self.lock_owners.insert(ev.resource_id, ev.task_id);
                }
            }
            SyncKind::LockRelease => {
                if ev.outcome == SyncOutcome::Ok {
                    match self.lock_owners.remove(&ev.resource_id) {
                        Some(holder) if holder == ev.task_id => {}
                        Some(holder) => {
                            return Err(mismatch_for(
                                ev,
                                "lock_owner",
                                format!("task {holder}"),
                                format!("task {}", ev.task_id),
                                "lock released by non-owner task",
                            ));
                        }
                        None => {
                            return Err(mismatch_for(
                                ev,
                                "lock_owner",
                                "held".to_owned(),
                                "unlocked".to_owned(),
                                "lock released while not held",
                            ));
                        }
                    }
                }
            }
            SyncKind::ChanSend | SyncKind::ChanTrySend => {
                if ev.outcome == SyncOutcome::Ok {
                    if self.closed_channels.contains(&ev.resource_id) {
                        return Err(mismatch_for(
                            ev,
                            "channel_state",
                            "open".to_owned(),
                            "closed".to_owned(),
                            "channel send succeeded after close",
                        ));
                    }
                    if ev.msg_id != 0
                        && self
                            .sent_messages
                            .insert((ev.resource_id, ev.msg_id), ev.value)
                            .is_some()
                    {
                        return Err(mismatch_for(
                            ev,
                            "msg_id",
                            "unique msg_id".to_owned(),
                            ev.msg_id.to_string(),
                            "duplicate channel send msg_id",
                        ));
                    }
                }
            }
            SyncKind::ChanRecv | SyncKind::ChanTryRecv => {
                if ev.outcome == SyncOutcome::Ok && ev.msg_id != 0 {
                    if let Some(sent_val) = self.sent_messages.remove(&(ev.resource_id, ev.msg_id)) {
                        // Native C11 `chan_mcr_locked` records monotonic `chan->seq` in `value`
                        // rather than payload bytes, so paired recv seq must be >= send seq
                        // (equal only on direct zero-capacity rendezvous handoff).
                        if ev.value < sent_val {
                            return Err(mismatch_for(
                                ev,
                                "value",
                                format!(">= {sent_val}"),
                                ev.value.to_string(),
                                "channel recv sequence regressed before paired send",
                            ));
                        }
                    } else if ev.dep_core.is_some() {
                        return Err(mismatch_for(
                            ev,
                            "msg_id",
                            format!("sent msg_id={}", ev.msg_id),
                            "missing".to_owned(),
                            "channel recv referenced unsent msg_id",
                        ));
                    }
                }
            }
            SyncKind::ChanClose => {
                if ev.outcome == SyncOutcome::Ok {
                    self.closed_channels.insert(ev.resource_id);
                }
            }
            SyncKind::AtomicStore => {
                if ev.outcome == SyncOutcome::Ok {
                    self.atomic_values.insert(ev.resource_id, ev.value);
                }
            }
            SyncKind::AtomicLoad => {
                if let Some(&expected) = self.atomic_values.get(&ev.resource_id) {
                    if ev.value != expected {
                        return Err(mismatch_for(
                            ev,
                            "value",
                            expected.to_string(),
                            ev.value.to_string(),
                            "atomic load value diverged from last store/rmw",
                        ));
                    }
                } else {
                    self.atomic_values.insert(ev.resource_id, ev.value);
                }
            }
            SyncKind::AtomicRmw => {
                self.atomic_values.insert(ev.resource_id, ev.value);
            }
            SyncKind::Barrier => {
                let prev = self.barrier_epochs.get(&ev.resource_id).copied().unwrap_or(0);
                if ev.value < prev {
                    return Err(mismatch_for(
                        ev,
                        "barrier_epoch",
                        format!(">= {prev}"),
                        ev.value.to_string(),
                        "barrier epoch regressed during replay",
                    ));
                }
                self.barrier_epochs.insert(ev.resource_id, ev.value);
            }
            SyncKind::ClockRead => {
                let key = (ev.core_id, ev.resource_id);
                let prev = self.last_clock.get(&key).copied().unwrap_or(0);
                if ev.value < prev {
                    return Err(mismatch_for(
                        ev,
                        "clock_ns",
                        format!(">= {prev}"),
                        ev.value.to_string(),
                        "monotonic clock reading regressed on core",
                    ));
                }
                self.last_clock.insert(key, ev.value);
            }
            SyncKind::ExternalEvent => {
                if !self.ext_by_res_seq.is_empty() {
                    let Some(&exp_digest) = self.ext_by_res_seq.get(&(ev.resource_id, ev.msg_id)) else {
                        return Err(mismatch_for(
                            ev,
                            "external_input",
                            format!("input (res={}, seq={})", ev.resource_id, ev.msg_id),
                            "missing".to_owned(),
                            "ExternalEvent referenced absent external_inputs entry",
                        ));
                    };
                    if let SyncOutcome::PayloadDigest(got) = ev.outcome {
                        if got != exp_digest {
                            return Err(mismatch_for(
                                ev,
                                "external_payload_digest",
                                format!("{exp_digest:#x}"),
                                format!("{got:#x}"),
                                "ExternalEvent payload digest diverged from external_inputs",
                            ));
                        }
                    }
                }
            }
            SyncKind::TrustedSyncPoint => {
                let Some(sym) = ev
                    .trusted_sym_id
                    .checked_sub(1)
                    .and_then(|idx| archive.trusted_symbols.get(idx as usize))
                else {
                    return Err(mismatch_for(
                        ev,
                        "trusted_sym_id",
                        format!("1..={}", archive.trusted_symbols.len()),
                        ev.trusted_sym_id.to_string(),
                        "TrustedSyncPoint symbol ID out of range",
                    ));
                };
                if archive.trusted_manifest.lookup(sym).is_none() {
                    return Err(mismatch_for(
                        ev,
                        "trusted_manifest",
                        format!("contract for `{sym}`"),
                        "missing".to_owned(),
                        "TrustedSyncPoint missing manifest contract",
                    ));
                }
            }
            SyncKind::ChanWait
            | SyncKind::ChanWake
            | SyncKind::ChanTimeout
            | SyncKind::ChanCancel
            | SyncKind::Fence
            | SyncKind::TaskSpawn
            | SyncKind::TaskJoin
            | SyncKind::TaskPark
            | SyncKind::TaskResume
            | SyncKind::TaskTrap
            | SyncKind::DeadlineCheck => {}
        }
        Ok(())
    }
}

/// Replays a decoded `SLMMCRR1` / `SLMMCR01` archive across `replay_cores` OS worker
/// threads while checking lock exclusivity, channel message integrity, atomic values,
/// barrier epochs, monotonic clocks, external input digests, and trusted contracts.
/// `finalize` produces the actual observed [`RunOutcome`] (e.g. from real re-execution).
pub fn verify_native_mcr_replay<F>(
    archive: &MulticoreArchive,
    replay_cores: usize,
    finalize: F,
) -> ReplayVerdict
where
    F: FnOnce() -> RunOutcome,
{
    let state = Mutex::new(NativeSyncState::from_archive(archive));
    ReplayScheduler::run_on_cores(
        archive,
        replay_cores,
        |ev| {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.apply_event(archive, ev)
        },
        finalize,
    )
}
