//! Lock-free, cache-line-padded per-core synchronization recorder (`SLMMCR01`).
//!
//! Each worker thread owns an exclusive `#[repr(align(64))]` [`CoreRecorder`] backed by a
//! pre-allocated `Vec<CompactSyncRecord>`. Recording a sync event performs zero allocations,
//! zero locks, and zero cross-core atomic writes on the recorder itself.

use crate::slimerun::{ReplayFidelity, RunEvent, SlimerunArchive, SlimerunHeader};

use super::trusted::TrustedSyncManifest;
use super::{
    CoreStream, CoverageState, ExternalInput, MulticoreArchive, MulticoreHeader, RunOutcome,
    SyncEvent, SyncKind, SyncOutcome, SLMMCR01_VERSION,
};

/// Producer coordinate returned when recording a linearization point so downstream
/// consumers (channel receiver, lock acquirer, atomic reader, barrier peer) record an
/// exact happens-before edge without a global lookup table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinearizedPoint {
    pub core_id: u32,
    pub core_seq: u64,
    pub resource_seq: u64,
}

/// Fixed 64-byte `Copy` sync record written directly into a pre-allocated per-core ring.
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactSyncRecord {
    pub core_seq: u64,
    pub resource_seq: u64,
    pub msg_id: u64,
    pub value: u64,
    pub outcome_data: u64,
    pub dep_seq: u64,
    pub dep_core: u32,
    pub resource_id: u32,
    pub task_id: u32,
    /// Packed metadata: bits 0..16 = `trusted_sym_id`, 16..24 = `kind`,
    /// 24..31 = `outcome_tag`, bit 31 = `has_dep`.
    pub meta: u32,
}

const _: () = assert!(std::mem::size_of::<CompactSyncRecord>() == 64);

impl CompactSyncRecord {
    const ZERO: Self = Self {
        core_seq: 0,
        resource_seq: 0,
        msg_id: 0,
        value: 0,
        outcome_data: 0,
        dep_seq: 0,
        dep_core: 0,
        resource_id: 0,
        task_id: 0,
        meta: 0,
    };

    #[inline]
    fn pack_meta(trusted_sym_id: u32, kind: u8, outcome_tag: u8, has_dep: bool) -> u32 {
        debug_assert!(trusted_sym_id <= u16::MAX as u32);
        debug_assert!(outcome_tag < 128);
        (trusted_sym_id & 0xffff)
            | (u32::from(kind) << 16)
            | (u32::from(outcome_tag & 0x7f) << 24)
            | (u32::from(has_dep) << 31)
    }

    fn to_event(self, core_id: u32) -> SyncEvent {
        let trusted_sym_id = self.meta & 0xffff;
        let kind_raw = ((self.meta >> 16) & 0xff) as u8;
        let outcome_tag = ((self.meta >> 24) & 0x7f) as u8;
        let has_dep = (self.meta >> 31) != 0;
        let kind = SyncKind::from_u8(kind_raw).expect("CompactSyncRecord stores valid SyncKind");
        let outcome = SyncOutcome::decode_parts(outcome_tag, self.outcome_data)
            .expect("CompactSyncRecord stores valid SyncOutcome");
        let (dep_core, dep_seq) = if has_dep {
            (Some(self.dep_core), Some(self.dep_seq))
        } else {
            (None, None)
        };
        SyncEvent {
            core_id,
            core_seq: self.core_seq,
            resource_seq: self.resource_seq,
            task_id: self.task_id,
            resource_id: self.resource_id,
            kind,
            outcome,
            msg_id: self.msg_id,
            value: self.value,
            dep_core,
            dep_seq,
            trusted_sym_id,
        }
    }
}

/// Cache-line-isolated single-writer event buffer owned by one logical core.
///
/// Backing slots are pre-initialized at construction so hot-path recording avoids both
/// allocator/growth branches and first-touch page faults.
#[repr(align(64))]
pub struct CoreRecorder {
    core_id: u32,
    next_seq: u64,
    len: usize,
    dropped_events: u64,
    records: Vec<CompactSyncRecord>,
}

impl CoreRecorder {
    pub fn new(core_id: u32, max_events: usize) -> Self {
        Self {
            core_id,
            next_seq: 1,
            len: 0,
            dropped_events: 0,
            records: vec![CompactSyncRecord::ZERO; max_events],
        }
    }

    #[inline]
    pub fn core_id(&self) -> u32 {
        self.core_id
    }

    #[inline]
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Reuses pre-faulted storage for the next run without touching the allocator.
    #[inline]
    pub fn reset(&mut self) {
        self.next_seq = 1;
        self.len = 0;
        self.dropped_events = 0;
    }

    /// Appends one synchronization record on the hot path (zero locks, zero allocations).
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &mut self,
        task_id: u32,
        resource_id: u32,
        resource_seq: u64,
        kind: SyncKind,
        outcome: SyncOutcome,
        msg_id: u64,
        value: u64,
        dep: Option<(u32, u64)>,
    ) -> LinearizedPoint {
        self.record_raw(
            task_id,
            resource_id,
            resource_seq,
            kind,
            outcome,
            msg_id,
            value,
            dep,
            0,
        )
    }

    /// Appends a declared `trusted` synchronization point bound to `trusted_sym_id` (`1..`).
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub fn record_trusted(
        &mut self,
        trusted_sym_id: u32,
        task_id: u32,
        point_id: u32,
        resource_seq: u64,
        outcome: SyncOutcome,
        msg_id: u64,
        value: u64,
        dep: Option<(u32, u64)>,
    ) -> LinearizedPoint {
        self.record_raw(
            task_id,
            point_id,
            resource_seq,
            SyncKind::TrustedSyncPoint,
            outcome,
            msg_id,
            value,
            dep,
            trusted_sym_id,
        )
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn record_raw(
        &mut self,
        task_id: u32,
        resource_id: u32,
        resource_seq: u64,
        kind: SyncKind,
        outcome: SyncOutcome,
        msg_id: u64,
        value: u64,
        dep: Option<(u32, u64)>,
        trusted_sym_id: u32,
    ) -> LinearizedPoint {
        let core_seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let Some(slot) = self.records.get_mut(self.len) else {
            self.dropped_events = self.dropped_events.saturating_add(1);
            return LinearizedPoint {
                core_id: self.core_id,
                core_seq,
                resource_seq,
            };
        };
        if trusted_sym_id > u16::MAX as u32 {
            self.dropped_events = self.dropped_events.saturating_add(1);
            return LinearizedPoint {
                core_id: self.core_id,
                core_seq,
                resource_seq,
            };
        }
        let (outcome_tag, outcome_data) = outcome.encode_parts();
        let (has_dep, dep_core, dep_seq) = match dep {
            Some((dc, ds)) => (true, dc, ds),
            None => (false, 0, 0),
        };
        *slot = CompactSyncRecord {
            core_seq,
            resource_seq,
            msg_id,
            value,
            outcome_data,
            dep_seq,
            dep_core,
            resource_id,
            task_id,
            meta: CompactSyncRecord::pack_meta(trusted_sym_id, kind as u8, outcome_tag, has_dep),
        };
        self.len += 1;
        LinearizedPoint {
            core_id: self.core_id,
            core_seq,
            resource_seq,
        }
    }

    pub fn into_core_stream(self) -> CoreStream {
        let core_id = self.core_id;
        let dropped_events = self.dropped_events;
        let events = self
            .records
            .into_iter()
            .take(self.len)
            .map(|r| r.to_event(core_id))
            .collect();
        CoreStream {
            core_id,
            events,
            dropped_events,
        }
    }
}

/// Multi-core recording session assembling cache-line-isolated [`CoreRecorder`] streams
/// into a validated [`MulticoreArchive`].
pub struct MulticoreRecorder {
    pub build_sha256: [u8; 32],
    pub iface_sha256: [u8; 32],
    pub target_triple: String,
    pub seed: u64,
    pub fidelity: ReplayFidelity,
    pub trusted_symbols: Vec<String>,
    pub trusted_manifest: TrustedSyncManifest,
    pub external_inputs: Vec<ExternalInput>,
    cores: Vec<CoreRecorder>,
}

impl MulticoreRecorder {
    pub fn new(recorded_cores: usize, max_events_per_core: usize, seed: u64) -> Self {
        let cores = (0..recorded_cores)
            .map(|id| CoreRecorder::new(id as u32, max_events_per_core))
            .collect();
        Self {
            build_sha256: [0u8; 32],
            iface_sha256: [0u8; 32],
            target_triple: String::from("local"),
            seed,
            fidelity: ReplayFidelity::Exact,
            trusted_symbols: Vec::new(),
            trusted_manifest: TrustedSyncManifest::default(),
            external_inputs: Vec::new(),
            cores,
        }
    }

    /// Registers a `trusted` symbol before parallel execution begins, returning its 1-based ID.
    pub fn register_trusted_symbol(&mut self, symbol: impl Into<String>) -> u32 {
        let sym = symbol.into();
        if let Some(pos) = self.trusted_symbols.iter().position(|s| s == &sym) {
            return (pos + 1) as u32;
        }
        self.trusted_symbols.push(sym);
        self.trusted_symbols.len() as u32
    }

    /// Splits out per-core recorders so each worker thread borrows its own slot with zero locks.
    pub fn split_cores(&mut self) -> &mut [CoreRecorder] {
        &mut self.cores
    }

    /// Consumes all per-core recorders and finalizes a [`MulticoreArchive`].
    pub fn finish(self, expected_outcome: RunOutcome) -> MulticoreArchive {
        let recorded_cores = self.cores.len() as u32;
        let core_streams: Vec<CoreStream> = self
            .cores
            .into_iter()
            .map(CoreRecorder::into_core_stream)
            .collect();
        let total_dropped: u64 = core_streams
            .iter()
            .map(|s| s.dropped_events)
            .fold(0u64, u64::saturating_add);
        let coverage = if total_dropped > 0 {
            CoverageState::Dropped {
                dropped_events: total_dropped,
                reason: "per-core recording buffer exhausted".to_owned(),
            }
        } else {
            CoverageState::Complete
        };
        MulticoreArchive {
            header: MulticoreHeader {
                version: SLMMCR01_VERSION,
                build_sha256: self.build_sha256,
                iface_sha256: self.iface_sha256,
                target_triple: self.target_triple,
                seed: self.seed,
                recorded_cores,
                fidelity: self.fidelity,
                coverage,
            },
            core_streams,
            trusted_symbols: self.trusted_symbols,
            trusted_manifest: self.trusted_manifest,
            external_inputs: self.external_inputs,
            expected_outcome,
        }
    }
}

/// Imports legacy `SLMRUN01` sync events into a [`MulticoreArchive`].
///
/// Marks coverage [`CoverageState::Partial`] because `SLMRUN01` does not record
/// nonblocking poll outcomes, message identities, or observed atomic/clock values (E02).
pub fn from_slimerun_events(header: &SlimerunHeader, events: &[RunEvent]) -> MulticoreArchive {
    let mut by_core: std::collections::BTreeMap<u32, Vec<SyncEvent>> =
        std::collections::BTreeMap::new();
    let mut res_seq: std::collections::BTreeMap<u32, u64> = std::collections::BTreeMap::new();
    for ev in events {
        let Some(kind) = SyncKind::from_run_event_kind(ev.kind) else {
            continue;
        };
        let stream = by_core.entry(ev.task_id).or_default();
        let core_seq = (stream.len() as u64) + 1;
        let next_res = res_seq.entry(ev.target_id).or_insert(0);
        *next_res += 1;
        stream.push(SyncEvent {
            core_id: ev.task_id,
            core_seq,
            resource_seq: *next_res,
            task_id: ev.task_id,
            resource_id: ev.target_id,
            kind,
            outcome: SyncOutcome::Unspecified,
            msg_id: 0,
            value: 0,
            dep_core: None,
            dep_seq: None,
            trusted_sym_id: 0,
        });
    }
    let core_streams: Vec<CoreStream> = by_core
        .into_iter()
        .map(|(core_id, events)| CoreStream {
            core_id,
            events,
            dropped_events: 0,
        })
        .collect();
    let recorded_cores = core_streams.len().max(1) as u32;
    MulticoreArchive {
        header: MulticoreHeader {
            version: SLMMCR01_VERSION,
            build_sha256: header.build_sha256,
            iface_sha256: header.iface_sha256,
            target_triple: header.target_triple.clone(),
            seed: header.seed,
            recorded_cores,
            fidelity: header.fidelity,
            coverage: CoverageState::Partial {
                reason: "imported from SLMRUN01: missing msg_id, outcome, value, and producer deps (E02)"
                    .to_owned(),
            },
        },
        core_streams,
        trusted_symbols: Vec::new(),
        trusted_manifest: TrustedSyncManifest::default(),
        external_inputs: Vec::new(),
        expected_outcome: RunOutcome::new(Vec::new(), Vec::new(), None),
    }
}

/// Projects representable sync events of a [`MulticoreArchive`] into a `SLMRUN01` archive.
pub fn to_slimerun_archive(archive: &MulticoreArchive) -> SlimerunArchive {
    let header = SlimerunHeader {
        build_sha256: archive.header.build_sha256,
        iface_sha256: archive.header.iface_sha256,
        target_triple: archive.header.target_triple.clone(),
        seed: archive.header.seed,
        fidelity: archive.header.fidelity,
        ring_tasks: archive.header.recorded_cores,
        ..SlimerunHeader::default()
    };
    let mut out = SlimerunArchive::new(header);
    out.events = archive.to_run_events();
    out
}
