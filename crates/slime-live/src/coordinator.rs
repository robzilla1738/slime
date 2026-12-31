//! Lock-ordered live update coordinator with CoW snapshot cutover, replay gating,
//! probation window, instant lossless rollback, and bounded resource usage.

use std::collections::{BTreeSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::LiveError;
use crate::hash::hex_encode;
use crate::proof::{prove_candidate_against_recordings, record_live_exchange, RecordingBuffer};
use crate::version::{
    catch_panic_result, panic_payload_string, schema_structural_hash, schema_structurally_equal,
    validate_state_against_schema, LiveProgram, LiveRequest, LiveResponse, LiveState, MigrationFn,
    RecordedCase, RequestOutcome, StateSchema, UpdatePlan,
};

/// Configuration controlling replay gating, probation, pause budgets, and bounded memory.
#[derive(Clone, Debug)]
pub struct LiveConfig {
    /// Maximum permissible swap/cutover pause in microseconds (W07 requirement: `< 5,000 us`).
    pub max_pause_budget_us: u64,
    /// Minimum number of recorded `SLMRUN02` archives required to prove each candidate.
    pub min_recordings_for_update: usize,
    /// Maximum number of live request recordings retained in the rolling ring.
    pub max_retained_recordings: usize,
    /// Maximum aggregate encoded byte size of retained live recordings.
    pub max_retained_recording_bytes: usize,
    /// Number of successful live requests required post-swap to leave probation.
    pub probation_requests: usize,
    /// Maximum committed post-swap requests buffered for automatic/explicit lossless rollback.
    pub max_rollback_journal: usize,
    /// Maximum delta requests replayed inline inside the cutover lock.
    pub max_inline_delta: usize,
    /// Maximum delta requests buffered during an unlocked migration before retrying snapshot.
    pub max_delta_ring: usize,
    /// Maximum catch-up rounds before aborting a swap without touching the active slot.
    pub max_catchup_rounds: usize,
    /// Maximum quarantined faulted content digests retained in memory.
    pub max_faulted_digests: usize,
    /// Maximum audit entries retained in memory.
    pub max_history_events: usize,
    /// Maximum latency samples retained per percentile histogram.
    pub max_metric_samples: usize,
    /// Maximum rollback-triggered retries allowed for a single live request.
    pub max_serve_retries: usize,
    /// Maximum benign cutover/drain spins allowed when re-reading the active slot.
    pub max_cutover_spins: usize,
    /// Maximum time `update()` waits for a previous probation window to settle.
    pub probation_wait_timeout_ms: u64,
    /// Whether traps on an already-promoted `Active` version automatically roll back when warm.
    pub rollback_on_trap_when_active: bool,
    /// Whether `serve()` appends live requests into the rolling `SLMRUN02` recording buffer.
    pub auto_record_live_requests: bool,
    /// Logical schema identifier emitted into live-recorded `SLMRUN02` headers.
    pub recording_schema_id: String,
    /// Logical handler function name emitted into live-recorded `SLMRUN02` headers.
    pub recording_handler_fn: String,
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self {
            max_pause_budget_us: 5_000,
            min_recordings_for_update: 1,
            max_retained_recordings: 64,
            max_retained_recording_bytes: 8 * 1024 * 1024,
            probation_requests: 4,
            max_rollback_journal: 256,
            max_inline_delta: 16,
            max_delta_ring: 1024,
            max_catchup_rounds: 8,
            max_faulted_digests: 4_096,
            max_history_events: 128,
            max_metric_samples: 100_000,
            max_serve_retries: 8,
            max_cutover_spins: 512,
            probation_wait_timeout_ms: 100,
            rollback_on_trap_when_active: false,
            auto_record_live_requests: true,
            recording_schema_id: "default_v1".to_owned(),
            recording_handler_fn: "handle_request".to_owned(),
        }
    }
}

impl LiveConfig {
    /// Validates internal invariants on configuration limits.
    pub fn validate(&self) -> Result<(), LiveError> {
        if self.max_pause_budget_us == 0 {
            return Err(LiveError::InvalidConfig(
                "max_pause_budget_us must be > 0".to_owned(),
            ));
        }
        if self.min_recordings_for_update == 0 {
            return Err(LiveError::InvalidConfig(
                "min_recordings_for_update must be >= 1 (recording proof cannot be disabled)"
                    .to_owned(),
            ));
        }
        if self.probation_requests > self.max_rollback_journal {
            return Err(LiveError::InvalidConfig(
                "probation_requests cannot exceed max_rollback_journal".to_owned(),
            ));
        }
        if self.max_delta_ring == 0 {
            return Err(LiveError::InvalidConfig(
                "max_delta_ring must be > 0".to_owned(),
            ));
        }
        if self.max_catchup_rounds == 0 {
            return Err(LiveError::InvalidConfig(
                "max_catchup_rounds must be > 0".to_owned(),
            ));
        }
        if self.max_faulted_digests == 0 {
            return Err(LiveError::InvalidConfig(
                "max_faulted_digests must be > 0".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Lifecycle state of a hosted [`VersionSlot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotStatus {
    /// Serving traffic normally after passing probation (or initial boot).
    Active,
    /// Serving traffic immediately post-swap; any trap/panic rolls back automatically.
    Probation {
        /// Remaining successful requests required before promoting to `Active`.
        remaining: usize,
    },
    /// Retained warm and untouched, ready for instantaneous rollback.
    WarmPrevious,
    /// Faulted and rolled back; rejects any further execution.
    RolledBack,
    /// Replaced and eligible to drop once in-flight references finish.
    Retired,
}

/// Summary percentiles computed from recorded microsecond samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LatencySummary {
    /// Number of samples represented.
    pub count: usize,
    /// 50th percentile in microseconds.
    pub p50_us: u64,
    /// 95th percentile in microseconds.
    pub p95_us: u64,
    /// 99th percentile in microseconds.
    pub p99_us: u64,
    /// Maximum observed duration in microseconds.
    pub max_us: u64,
}

#[derive(Clone, Debug)]
struct LatencySamples {
    cap: usize,
    ring: VecDeque<u64>,
}

impl LatencySamples {
    fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            ring: VecDeque::new(),
        }
    }

    fn push(&mut self, value_us: u64) {
        if self.ring.len() >= self.cap {
            self.ring.pop_front();
        }
        self.ring.push_back(value_us);
    }

    fn summarize(&self) -> LatencySummary {
        if self.ring.is_empty() {
            return LatencySummary::default();
        }
        let mut sorted: Vec<u64> = self.ring.iter().copied().collect();
        sorted.sort_unstable();
        let last = sorted.len() - 1;
        let pct = |num: usize, den: usize| -> u64 {
            let idx = (last * num).div_ceil(den).min(last);
            sorted[idx]
        };
        LatencySummary {
            count: sorted.len(),
            p50_us: pct(50, 100),
            p95_us: pct(95, 100),
            p99_us: pct(99, 100),
            max_us: sorted[last],
        }
    }
}

/// Snapshot of runtime counters and pause percentiles emitted by [`LiveUpdater::metrics`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveMetrics {
    /// Requests completed with [`RequestOutcome::Ok`].
    pub served_ok: u64,
    /// Requests completed with [`RequestOutcome::AppRejected`].
    pub served_app_rejected: u64,
    /// Requests transparently retried across a cutover or rollback.
    pub retried_requests: u64,
    /// Updates that swapped in and remained active after passing probation/probe.
    pub updates_committed: u64,
    /// Updates rejected cleanly prior to cutover (zero disruption to active version).
    pub updates_rejected_pre_swap: u64,
    /// Updates rolled back automatically after cutover due to canary or live trap.
    pub updates_rolled_back_post_swap: u64,
    /// Explicit manual rollbacks performed.
    pub explicit_rollbacks: u64,
    /// Number of cutover pauses that exceeded [`LiveConfig::max_pause_budget_us`].
    pub swap_pause_violations: u64,
    /// Cutover pause percentiles (lock-held duration during atomic swap).
    pub swap_pauses: LatencySummary,
    /// Rollback pause percentiles (lock-held duration during rollback).
    pub rollback_pauses: LatencySummary,
    /// CoW snapshot pause percentiles.
    pub snapshot_pauses: LatencySummary,
    /// End-to-end live request latency percentiles (including retries).
    pub serve_latencies: LatencySummary,
}

#[derive(Clone, Debug)]
struct MetricsInner {
    served_ok: u64,
    served_app_rejected: u64,
    retried_requests: u64,
    updates_committed: u64,
    updates_rejected_pre_swap: u64,
    updates_rolled_back_post_swap: u64,
    explicit_rollbacks: u64,
    swap_pause_violations: u64,
    swap_pauses: LatencySamples,
    rollback_pauses: LatencySamples,
    snapshot_pauses: LatencySamples,
    serve_latencies: LatencySamples,
}

impl MetricsInner {
    fn new(cap: usize) -> Self {
        Self {
            served_ok: 0,
            served_app_rejected: 0,
            retried_requests: 0,
            updates_committed: 0,
            updates_rejected_pre_swap: 0,
            updates_rolled_back_post_swap: 0,
            explicit_rollbacks: 0,
            swap_pause_violations: 0,
            swap_pauses: LatencySamples::new(cap),
            rollback_pauses: LatencySamples::new(cap),
            snapshot_pauses: LatencySamples::new(cap),
            serve_latencies: LatencySamples::new(cap),
        }
    }

    fn snapshot(&self) -> LiveMetrics {
        LiveMetrics {
            served_ok: self.served_ok,
            served_app_rejected: self.served_app_rejected,
            retried_requests: self.retried_requests,
            updates_committed: self.updates_committed,
            updates_rejected_pre_swap: self.updates_rejected_pre_swap,
            updates_rolled_back_post_swap: self.updates_rolled_back_post_swap,
            explicit_rollbacks: self.explicit_rollbacks,
            swap_pause_violations: self.swap_pause_violations,
            swap_pauses: self.swap_pauses.summarize(),
            rollback_pauses: self.rollback_pauses.summarize(),
            snapshot_pauses: self.snapshot_pauses.summarize(),
            serve_latencies: self.serve_latencies.summarize(),
        }
    }
}

/// Result returned when [`LiveUpdater::update`] completes cutover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// Candidate proved, migrated, swapped in, and passed any post-swap canary probe.
    Committed {
        /// Previous active generation (now warm for instant rollback).
        from_gen: u64,
        /// Newly active generation.
        to_gen: u64,
        /// Number of `SLMRUN02` recordings proved against the candidate.
        recordings_proved: usize,
        /// CoW snapshot capture pause in microseconds.
        snapshot_pause_us: u64,
        /// Atomic cutover critical-section pause in microseconds.
        cutover_pause_us: u64,
        /// Whether an explicit migration converter ran.
        migrated: bool,
        /// Number of delta requests replayed onto the candidate during catch-up.
        delta_replayed: usize,
        /// Whether the new version is currently serving inside its probation window.
        in_probation: bool,
    },
    /// Candidate swapped in and then failed a post-swap probe or live request; rolled back cleanly.
    RolledBackPostSwap {
        /// Generation restored as active.
        kept_gen: u64,
        /// Faulted candidate generation.
        faulted_gen: u64,
        /// Cutover pause incurred on the forward swap in microseconds.
        cutover_pause_us: u64,
        /// Cutover pause incurred on the rollback swap in microseconds.
        rollback_pause_us: u64,
        /// Committed probation requests replayed onto the warm previous version.
        replayed_probation: usize,
        /// Diagnostic description of the post-swap fault.
        reason: String,
    },
}

/// Result returned by [`LiveUpdater::rollback`] or [`LiveUpdater::rollback_to_pre_swap_snapshot`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollbackOutcome {
    /// Generation rolled back from.
    pub from_gen: u64,
    /// Warm generation restored as active.
    pub to_gen: u64,
    /// Rollback critical-section duration in microseconds.
    pub rollback_pause_us: u64,
    /// Number of committed post-swap requests replayed onto the restored version.
    pub replayed_requests: usize,
    /// Whether the supplied reverse migration converter ran instead of journal replay.
    pub used_reverse_migration: bool,
    /// Number of post-swap requests explicitly discarded (only non-zero via `rollback_to_pre_swap_snapshot`).
    pub dropped_requests: usize,
}

/// Bounded audit log record summarizing an update or rollback event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateAuditEntry {
    /// Event kind (`commit`, `reject_pre_swap`, `rollback_post_swap`, `rollback_explicit`).
    pub kind: String,
    /// Source generation.
    pub from_gen: u64,
    /// Target or faulted generation.
    pub to_gen: u64,
    /// Pause duration in microseconds.
    pub pause_us: u64,
    /// Brief detail string.
    pub detail: String,
}

struct SlotInner {
    status: SlotStatus,
    state: LiveState,
    tracking_delta: bool,
    delta_overflowed: bool,
    delta_ring: VecDeque<(u64, LiveRequest)>,
    rollback_journal: Vec<LiveRequest>,
    rollback_journal_overflowed: bool,
    post_swap_requests: u64,
}

struct VersionSlot {
    program: Arc<dyn LiveProgram>,
    reverse_migration: Option<MigrationFn>,
    inner: Mutex<SlotInner>,
}

impl VersionSlot {
    fn new(
        program: Arc<dyn LiveProgram>,
        state: LiveState,
        status: SlotStatus,
        reverse_migration: Option<MigrationFn>,
    ) -> Self {
        Self {
            program,
            reverse_migration,
            inner: Mutex::new(SlotInner {
                status,
                state,
                tracking_delta: false,
                delta_overflowed: false,
                delta_ring: VecDeque::new(),
                rollback_journal: Vec::new(),
                rollback_journal_overflowed: false,
                post_swap_requests: 0,
            }),
        }
    }

    fn generation(&self) -> u64 {
        self.program.meta().generation
    }

    fn status(&self) -> Result<SlotStatus, LiveError> {
        self.inner
            .lock()
            .map(|g| g.status)
            .map_err(|_| LiveError::InternalPoisoned("slot.inner"))
    }
}

struct ActiveView {
    active: Arc<VersionSlot>,
    previous: Option<Arc<VersionSlot>>,
}

/// Bounded FIFO quarantine of faulted candidate SHA-256 digests.
///
/// While a digest remains inside the bounded `cap` window (default `4,096`),
/// re-deploying it fails with [`LiveError::FaultedVersionRejected`]. Once more than
/// `cap` distinct faulted digests arrive, the oldest digest is evicted so memory stays
/// strictly bounded across long-lived processes.
struct FaultedQuarantine {
    cap: usize,
    set: BTreeSet<[u8; 32]>,
    order: VecDeque<[u8; 32]>,
}

impl FaultedQuarantine {
    fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            set: BTreeSet::new(),
            order: VecDeque::new(),
        }
    }

    fn contains(&self, digest: &[u8; 32]) -> bool {
        self.set.contains(digest)
    }

    fn insert(&mut self, digest: [u8; 32]) {
        if self.set.contains(&digest) {
            return;
        }
        while self.order.len() >= self.cap {
            if let Some(evicted) = self.order.pop_front() {
                self.set.remove(&evicted);
            }
        }
        self.set.insert(digest);
        self.order.push_back(digest);
    }
}

/// Thread-safe coordinator hosting a live program with replay-gated updates and instant rollback.
///
/// Lock order (strictly acyclic — never violated anywhere in this module):
/// 1. `swap_mu` (serializes `update()` and `rollback()`; never held on `serve()` fast path)
/// 2. one `VersionSlot::inner` lock at a time (never holds two slot locks simultaneously)
/// 3. `active_view` (leaf `RwLock`, held only for `Arc` clone/swap)
/// 4. leaf locks: `recorder_mu`, `faulted_mu`, `metrics_mu`, `audit_mu`.
pub struct LiveUpdater {
    config: LiveConfig,
    high_water_gen: AtomicU64,
    swap_mu: Mutex<()>,
    active_view: RwLock<ActiveView>,
    recorder_mu: Mutex<RecordingBuffer>,
    faulted_mu: Mutex<FaultedQuarantine>,
    metrics_mu: Mutex<MetricsInner>,
    audit_mu: Mutex<VecDeque<UpdateAuditEntry>>,
}

impl LiveUpdater {
    /// Initializes a new coordinator serving `initial_program` with `initial_state`.
    pub fn new(
        config: LiveConfig,
        initial_program: Arc<dyn LiveProgram>,
        initial_state: LiveState,
    ) -> Result<Self, LiveError> {
        config.validate()?;
        let meta = initial_program.meta();
        if meta.content_sha256 == [0u8; 32] {
            return Err(LiveError::InvalidConfig(
                "initial content_sha256 must be non-zero".to_owned(),
            ));
        }
        if initial_state.capability_epoch != meta.capability_epoch {
            return Err(LiveError::EpochMismatch {
                expected: meta.capability_epoch,
                actual: initial_state.capability_epoch,
            });
        }
        validate_state_against_schema(&initial_state.values, &meta.schema)?;
        if !schema_structurally_equal(&initial_state.schema, &meta.schema) {
            return Err(LiveError::SchemaInvalid(
                "initial state schema does not match initial program schema".to_owned(),
            ));
        }
        let init_check = catch_panic_result(|| initial_program.init_check(&initial_state));
        if let Err(err) = init_check {
            let reason = match err {
                Ok(e) => e,
                Err(p) => format!("panic: {p}"),
            };
            return Err(LiveError::InitFailed {
                to_gen: meta.generation,
                reason,
            });
        }
        let inv_check = catch_panic_result(|| initial_program.validate_invariant(&initial_state));
        if let Err(err) = inv_check {
            let reason = match err {
                Ok(e) => e,
                Err(p) => format!("panic: {p}"),
            };
            return Err(LiveError::InvariantFailed {
                generation: meta.generation,
                reason,
            });
        }

        let initial_gen = initial_program.meta().generation;
        let slot = Arc::new(VersionSlot::new(
            initial_program,
            initial_state,
            SlotStatus::Active,
            None,
        ));
        Ok(Self {
            high_water_gen: AtomicU64::new(initial_gen),
            recorder_mu: Mutex::new(RecordingBuffer::new(
                config.max_retained_recordings,
                config.max_retained_recording_bytes,
            )),
            faulted_mu: Mutex::new(FaultedQuarantine::new(config.max_faulted_digests)),
            metrics_mu: Mutex::new(MetricsInner::new(config.max_metric_samples)),
            audit_mu: Mutex::new(VecDeque::with_capacity(config.max_history_events.min(128))),
            swap_mu: Mutex::new(()),
            active_view: RwLock::new(ActiveView {
                active: slot,
                previous: None,
            }),
            config,
        })
    }

    /// Returns the active generation number.
    pub fn active_generation(&self) -> Result<u64, LiveError> {
        let view = self
            .active_view
            .read()
            .map_err(|_| LiveError::InternalPoisoned("active_view"))?;
        Ok(view.active.generation())
    }

    /// Returns the highest generation ever swapped live (never decreases across rollbacks).
    pub fn high_water_generation(&self) -> u64 {
        self.high_water_gen.load(Ordering::SeqCst)
    }

    /// Returns the warm previous generation, if retained.
    pub fn previous_generation(&self) -> Result<Option<u64>, LiveError> {
        let view = self
            .active_view
            .read()
            .map_err(|_| LiveError::InternalPoisoned("active_view"))?;
        Ok(view.previous.as_ref().map(|p| p.generation()))
    }

    /// Returns the lifecycle status of the active version slot.
    pub fn active_status(&self) -> Result<SlotStatus, LiveError> {
        let slot = self.load_active_slot()?;
        slot.status()
    }

    /// Returns the number of retained live recordings currently in the proof ring.
    pub fn recording_count(&self) -> Result<usize, LiveError> {
        let rec = self
            .recorder_mu
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("recorder_mu"))?;
        Ok(rec.len())
    }

    /// Returns the number of quarantined faulted candidate digests.
    pub fn faulted_digest_count(&self) -> Result<usize, LiveError> {
        let q = self
            .faulted_mu
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("faulted_mu"))?;
        Ok(q.set.len())
    }

    /// Returns the number of retained version slots (`1` or `2`).
    pub fn retained_slot_count(&self) -> Result<usize, LiveError> {
        let view = self
            .active_view
            .read()
            .map_err(|_| LiveError::InternalPoisoned("active_view"))?;
        Ok(1 + usize::from(view.previous.is_some()))
    }

    /// Returns a copy of the bounded update/rollback audit trail.
    pub fn audit_log(&self) -> Result<Vec<UpdateAuditEntry>, LiveError> {
        let log = self
            .audit_mu
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("audit_mu"))?;
        Ok(log.iter().cloned().collect())
    }

    /// Returns a snapshot of metrics and pause percentiles.
    pub fn metrics(&self) -> Result<LiveMetrics, LiveError> {
        let m = self
            .metrics_mu
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("metrics_mu"))?;
        Ok(m.snapshot())
    }

    /// Appends a recorded `SLMRUN02` case directly into the bounded proof buffer.
    pub fn push_recording(&self, case: RecordedCase) -> Result<bool, LiveError> {
        let mut rec = self
            .recorder_mu
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("recorder_mu"))?;
        Ok(rec.push(case))
    }

    /// Captures a `SLMSNP01`-encoded portable snapshot of the active version's state.
    pub fn snapshot_active_slmsnp01(&self, snapshot_id: u64) -> Result<Vec<u8>, LiveError> {
        let slot = self.load_active_slot()?;
        let prog_sha = slot.program.meta().content_sha256;
        let mut guard = slot
            .inner
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
        guard.state.encode_slmsnp01(snapshot_id, prog_sha)
    }

    /// Reads a clone of an active schema field value (useful for tests and inspection).
    pub fn active_field(&self, name: &str) -> Result<Option<crate::version::StateValue>, LiveError> {
        let slot = self.load_active_slot()?;
        let guard = slot
            .inner
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
        Ok(guard.state.get_field(name).cloned())
    }

    /// Reads bytes from the active version's CoW heap (useful for snapshot verification).
    pub fn read_active_heap(&self, addr: usize, len: usize) -> Result<Vec<u8>, LiveError> {
        let slot = self.load_active_slot()?;
        let guard = slot
            .inner
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
        guard
            .state
            .heap
            .read(addr, len)
            .map_err(|e| LiveError::SnapshotFailed(e.to_string()))
    }

    /// Returns the active state's monotonic committed request sequence number.
    pub fn active_seq(&self) -> Result<u64, LiveError> {
        let slot = self.load_active_slot()?;
        let guard = slot
            .inner
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
        Ok(guard.state.seq)
    }

    /// Serves a single live request atomically against the active generation.
    ///
    /// Guarantees:
    /// - Transparently retries across benign atomic swaps without losing the request.
    /// - On a trap/panic/invariant breach during probation (or when
    ///   [`LiveConfig::rollback_on_trap_when_active`] is enabled), restores pre-request state,
    ///   triggers an atomic rollback to the warm previous version (replaying committed probation
    ///   requests), and retries the request on the restored version.
    pub fn serve(&self, req: &LiveRequest) -> Result<LiveResponse, LiveError> {
        let req_t0 = Instant::now();
        let mut cutover_spins = 0usize;
        let mut fault_retries = 0usize;

        loop {
            let slot = self.load_active_slot()?;
            let outcome_or_retry = {
                let mut guard = slot
                    .inner
                    .lock()
                    .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;

                match guard.status {
                    SlotStatus::WarmPrevious | SlotStatus::RolledBack | SlotStatus::Retired => {
                        None
                    }
                    SlotStatus::Active | SlotStatus::Probation { .. } => {
                        let in_probation = matches!(guard.status, SlotStatus::Probation { .. });
                        // Snapshot unconditionally before every request so even a mutating read
                        // handler that traps or panics leaves zero partial state corruption.
                        let backup = Some(guard.state.cow_checkpoint());
                        let prestate = if self.config.auto_record_live_requests {
                            slot.program.prestate_before_request(&guard.state, req)
                        } else {
                            Vec::new()
                        };

                        let call_res = catch_unwind(AssertUnwindSafe(|| {
                            slot.program.handle(&mut guard.state, req)
                        }));

                        let req_out = match call_res {
                            Ok(o) => o,
                            Err(p) => {
                                RequestOutcome::Trap(format!("panic: {}", panic_payload_string(p)))
                            }
                        };

                        match req_out {
                            RequestOutcome::Ok(resp) => {
                                if in_probation || self.config.rollback_on_trap_when_active {
                                    let inv = catch_panic_result(|| {
                                        slot.program.validate_invariant(&guard.state)
                                    });
                                    if let Err(err) = inv {
                                        if let Some(prev) = backup {
                                            guard.state = prev;
                                        }
                                        let reason = match err {
                                            Ok(e) => format!("invariant failed: {e}"),
                                            Err(p) => format!("invariant panicked: {p}"),
                                        };
                                        Some(Err((slot.generation(), in_probation, reason)))
                                    } else {
                                        self.record_commit_in_slot(&mut guard, req, in_probation);
                                        Some(Ok((true, prestate, resp)))
                                    }
                                } else {
                                    self.record_commit_in_slot(&mut guard, req, false);
                                    Some(Ok((true, prestate, resp)))
                                }
                            }
                            RequestOutcome::AppRejected(resp) => Some(Ok((false, prestate, resp))),
                            RequestOutcome::Trap(reason) => {
                                if let Some(prev) = backup {
                                    guard.state = prev;
                                }
                                Some(Err((slot.generation(), in_probation, reason)))
                            }
                        }
                    }
                }
            };

            match outcome_or_retry {
                None => {
                    cutover_spins += 1;
                    self.bump_metric(|m| m.retried_requests += 1);
                    if cutover_spins > self.config.max_cutover_spins {
                        return Err(LiveError::RequestFailed {
                            request_id: req.request_id.clone(),
                            reason: "exceeded cutover spin budget while chasing active slot"
                                .to_owned(),
                        });
                    }
                    if cutover_spins > 32 {
                        // Back off briefly so OS preemption during a swap/rollback cannot exhaust
                        // max_cutover_spins or starve the updater thread holding the slot lock.
                        thread::sleep(Duration::from_micros(50));
                    } else if cutover_spins > 4 {
                        thread::yield_now();
                    }
                }
                Some(Ok((committed_ok, prestate, resp))) => {
                    if committed_ok && self.config.auto_record_live_requests {
                        let schema_ver =
                            u32::try_from(slot.program.meta().schema.generation.max(1))
                                .unwrap_or(u32::MAX);
                        if let Ok(case) = record_live_exchange(
                            &self.config.recording_schema_id,
                            schema_ver,
                            &self.config.recording_handler_fn,
                            prestate,
                            req,
                            &resp,
                        ) {
                            let _ = self.push_recording(case);
                        }
                    }
                    let elapsed_us = req_t0.elapsed().as_micros() as u64;
                    self.bump_metric(|m| {
                        if committed_ok {
                            m.served_ok += 1;
                        } else {
                            m.served_app_rejected += 1;
                        }
                        m.serve_latencies.push(elapsed_us);
                    });
                    return Ok(resp);
                }
                Some(Err((bad_gen, in_probation, reason))) => {
                    let can_auto_rollback =
                        in_probation || self.config.rollback_on_trap_when_active;
                    if can_auto_rollback && self.previous_generation()?.is_some() {
                        fault_retries += 1;
                        self.bump_metric(|m| m.retried_requests += 1);
                        if fault_retries > self.config.max_serve_retries {
                            return Err(LiveError::RequestFailed {
                                request_id: req.request_id.clone(),
                                reason: format!(
                                    "exceeded fault rollback retries after trap on gen {bad_gen}: {reason}"
                                ),
                            });
                        }
                        self.rollback_on_fault(bad_gen, &reason)?;
                        continue;
                    }
                    return Err(LiveError::RequestFailed {
                        request_id: req.request_id.clone(),
                        reason: format!("trap on gen {bad_gen}: {reason}"),
                    });
                }
            }
        }
    }

    fn record_commit_in_slot(&self, guard: &mut SlotInner, req: &LiveRequest, in_probation: bool) {
        guard.state.seq = guard.state.seq.saturating_add(1);
        let seq = guard.state.seq;
        guard.post_swap_requests = guard.post_swap_requests.saturating_add(1);

        if guard.tracking_delta {
            if guard.delta_ring.len() >= self.config.max_delta_ring {
                guard.delta_overflowed = true;
            } else {
                guard.delta_ring.push_back((seq, req.clone()));
            }
        }

        if !guard.rollback_journal_overflowed {
            if guard.rollback_journal.len() >= self.config.max_rollback_journal {
                guard.rollback_journal.clear();
                guard.rollback_journal_overflowed = true;
            } else {
                guard.rollback_journal.push(req.clone());
            }
        }

        if in_probation {
            if let SlotStatus::Probation { remaining } = guard.status {
                if remaining <= 1 {
                    guard.status = SlotStatus::Active;
                } else {
                    guard.status = SlotStatus::Probation {
                        remaining: remaining - 1,
                    };
                }
            }
        }
    }

    /// Executes the full verified live-update pipeline:
    /// 1. Validates generation, epoch, faulted-digest quarantine, and schema converter requirement.
    /// 2. Proves candidate offline against recent `SLMRUN02` recordings (unlocked).
    /// 3. Captures an O(dirty pages + chunks) CoW snapshot of the active slot.
    /// 4. Runs explicit migration, schema check, `init_check`, and `validate_invariant` (unlocked).
    /// 5. Catches up delta requests accrued during migration and swaps atomically (`< 5 ms` pause).
    /// 6. Keeps the old version warm and runs any `post_swap_probe` canary, rolling back on fault.
    pub fn update(&self, plan: UpdatePlan) -> Result<UpdateOutcome, LiveError> {
        let _swap_guard = self
            .swap_mu
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("swap_mu"))?;

        // Wait briefly for an active probation window to settle (either promote or roll back).
        self.wait_for_probation_settle()?;

        let old_slot = self.load_active_slot()?;
        let old_meta = old_slot.program.meta();
        let new_meta = plan.candidate.meta();

        // Phase 1: Metadata, monotonicity, epoch, quarantine, and converter checks (unlocked).
        if new_meta.content_sha256 == [0u8; 32] {
            return Err(self.reject_pre_swap(
                old_meta.generation,
                new_meta.generation,
                LiveError::InvalidConfig("candidate content_sha256 must be non-zero".to_owned()),
            ));
        }
        if plan.expected_base_gen != old_meta.generation {
            return Err(self.reject_pre_swap(
                old_meta.generation,
                new_meta.generation,
                LiveError::StaleBaseGeneration {
                    expected: plan.expected_base_gen,
                    actual: old_meta.generation,
                },
            ));
        }
        let hwm = self.high_water_gen.load(Ordering::SeqCst);
        if new_meta.generation <= old_meta.generation || new_meta.generation <= hwm {
            return Err(self.reject_pre_swap(
                old_meta.generation,
                new_meta.generation,
                LiveError::NonMonotonicGeneration {
                    active: old_meta.generation.max(hwm),
                    attempted: new_meta.generation,
                },
            ));
        }
        if new_meta.capability_epoch != old_meta.capability_epoch {
            return Err(self.reject_pre_swap(
                old_meta.generation,
                new_meta.generation,
                LiveError::EpochMismatch {
                    expected: old_meta.capability_epoch,
                    actual: new_meta.capability_epoch,
                },
            ));
        }
        if self.is_faulted(&new_meta.content_sha256)? {
            return Err(self.reject_pre_swap(
                old_meta.generation,
                new_meta.generation,
                LiveError::FaultedVersionRejected {
                    digest: hex_encode(&new_meta.content_sha256),
                },
            ));
        }

        let schema_changed = !schema_structurally_equal(&old_meta.schema, &new_meta.schema);
        if schema_changed && plan.migration.is_none() {
            return Err(self.reject_pre_swap(
                old_meta.generation,
                new_meta.generation,
                LiveError::MigrationRequired {
                    old_schema_hash: schema_structural_hash(&old_meta.schema),
                    new_schema_hash: schema_structural_hash(&new_meta.schema),
                },
            ));
        }

        // Phase 1b: Offline replay proof against retained SLMRUN02 recordings + extras (unlocked).
        let mut recordings = {
            let rec = self
                .recorder_mu
                .lock()
                .map_err(|_| LiveError::InternalPoisoned("recorder_mu"))?;
            rec.snapshot_cases()
        };
        recordings.extend(plan.extra_recordings.iter().cloned());

        let proof_summary = match prove_candidate_against_recordings(
            plan.candidate.as_ref(),
            &recordings,
            plan.contract.as_ref(),
            self.config.min_recordings_for_update,
        ) {
            Ok(s) => s,
            Err(err) => {
                // Quarantine candidate digests that failed execution proofs (`exit_code == 1`)
                // or attempted forbidden live OS I/O (`E_INCONCLUSIVE_UNSUPPORTED_EFFECT`).
                if matches!(
                    &err,
                    LiveError::ReplayProofFailed {
                        exit_code,
                        error_code,
                        ..
                    } if *exit_code == 1 || error_code == "E_INCONCLUSIVE_UNSUPPORTED_EFFECT"
                ) {
                    self.quarantine_digest(new_meta.content_sha256);
                }
                return Err(self.reject_pre_swap(old_meta.generation, new_meta.generation, err));
            }
        };

        // Phases 2-4: Snapshot, unlocked migration + init, delta catch-up, atomic cutover.
        let mut last_snapshot_pause_us;
        for attempt in 1..=self.config.max_catchup_rounds {
            // Phase 2: Brief CoW checkpoint capture & start tracking delta on old_slot.
            let snap_t0 = Instant::now();
            let (base_snap, cutover_seq) = {
                let mut old_g = old_slot
                    .inner
                    .lock()
                    .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
                if !matches!(old_g.status, SlotStatus::Active) {
                    return Err(self.reject_pre_swap(
                        old_meta.generation,
                        new_meta.generation,
                        LiveError::StaleBaseGeneration {
                            expected: old_meta.generation,
                            actual: old_slot.generation(),
                        },
                    ));
                }
                old_g.delta_ring.clear();
                old_g.delta_overflowed = false;
                old_g.tracking_delta = true;
                let s = old_g.state.cow_checkpoint();
                let seq = old_g.state.seq;
                (s, seq)
            };
            last_snapshot_pause_us = snap_t0.elapsed().as_micros() as u64;
            self.bump_metric(|m| m.snapshot_pauses.push(last_snapshot_pause_us));

            // Phase 3: Unlocked migration, schema validation, init_check, and invariant check.
            let migrated_res = self.prepare_candidate_state(
                old_meta.generation,
                new_meta.generation,
                &new_meta.schema,
                &base_snap,
                plan.migration.as_ref(),
                plan.candidate.as_ref(),
            );
            let mut candidate_state = match migrated_res {
                Ok(st) => st,
                Err(err) => {
                    self.stop_delta_tracking(&old_slot);
                    if matches!(
                        err,
                        LiveError::MigrationFailed { .. }
                            | LiveError::MigrationPanicked { .. }
                            | LiveError::MigrationInvalidState(_)
                            | LiveError::InitFailed { .. }
                            | LiveError::InvariantFailed { .. }
                    ) {
                        self.quarantine_digest(new_meta.content_sha256);
                    }
                    return Err(self.reject_pre_swap(old_meta.generation, new_meta.generation, err));
                }
            };
            let mut applied_seq = cutover_seq;
            let mut total_delta_replayed = 0usize;

            // Phase 3b: Unlocked delta catch-up passes before taking the final cutover lock.
            let mut need_resnapshot = false;
            for _ in 0..self.config.max_catchup_rounds {
                let (batch, overflowed) = {
                    let mut old_g = old_slot
                        .inner
                        .lock()
                        .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
                    let overflow = old_g.delta_overflowed;
                    let mut b = Vec::new();
                    while let Some(item) = old_g.delta_ring.pop_front() {
                        if item.0 > applied_seq {
                            b.push(item);
                        }
                    }
                    (b, overflow)
                };
                if overflowed {
                    need_resnapshot = true;
                    break;
                }
                for (seq, req) in &batch {
                    if let Err(err) = self.replay_delta_req(
                        old_meta.generation,
                        new_meta.generation,
                        plan.candidate.as_ref(),
                        &mut candidate_state,
                        req,
                    ) {
                        self.stop_delta_tracking(&old_slot);
                        self.quarantine_digest(new_meta.content_sha256);
                        return Err(self.reject_pre_swap(
                            old_meta.generation,
                            new_meta.generation,
                            err,
                        ));
                    }
                    applied_seq = *seq;
                    total_delta_replayed += 1;
                }
                if batch.len() < self.config.max_inline_delta {
                    break;
                }
            }
            if need_resnapshot {
                self.stop_delta_tracking(&old_slot);
                continue;
            }

            // Phase 4: Atomic cutover critical section (measured swap pause!).
            // Allocate no Vecs and drop no freed journals/rings while `old_g` is held.
            let swap_t0 = Instant::now();
            let mut old_g = old_slot
                .inner
                .lock()
                .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
            if old_g.delta_overflowed {
                old_g.tracking_delta = false;
                let stale_delta = std::mem::take(&mut old_g.delta_ring);
                drop(old_g);
                let pause_us = swap_t0.elapsed().as_micros() as u64;
                drop(stale_delta);
                self.record_swap_pause(pause_us);
                continue;
            }
            let tail_count = old_g
                .delta_ring
                .iter()
                .filter(|(seq, _)| *seq > applied_seq)
                .count();
            if tail_count > self.config.max_inline_delta {
                // Too much arrived while acquiring lock; retry unlocked catch-up from fresh snapshot.
                old_g.tracking_delta = false;
                let stale_delta = std::mem::take(&mut old_g.delta_ring);
                drop(old_g);
                let pause_us = swap_t0.elapsed().as_micros() as u64;
                drop(stale_delta);
                self.record_swap_pause(pause_us);
                if attempt == self.config.max_catchup_rounds {
                    return Err(self.reject_pre_swap(
                        old_meta.generation,
                        new_meta.generation,
                        LiveError::CatchupFailed {
                            attempts: attempt,
                            reason: format!(
                                "tail delta {tail_count} exceeded max_inline_delta {}",
                                self.config.max_inline_delta
                            ),
                        },
                    ));
                }
                continue;
            }

            let base_applied = applied_seq;
            let mut tail_err = None;
            for (seq, req) in old_g.delta_ring.iter().filter(|(seq, _)| *seq > base_applied) {
                if let Err(err) = self.replay_delta_req(
                    old_meta.generation,
                    new_meta.generation,
                    plan.candidate.as_ref(),
                    &mut candidate_state,
                    req,
                ) {
                    tail_err = Some(err);
                    break;
                }
                applied_seq = *seq;
                total_delta_replayed += 1;
            }
            if let Some(err) = tail_err {
                old_g.tracking_delta = false;
                let stale_delta = std::mem::take(&mut old_g.delta_ring);
                drop(old_g);
                let pause_us = swap_t0.elapsed().as_micros() as u64;
                drop(stale_delta);
                self.record_swap_pause(pause_us);
                self.quarantine_digest(new_meta.content_sha256);
                return Err(self.reject_pre_swap(old_meta.generation, new_meta.generation, err));
            }

            // Re-sync candidate seq and install new slot while keeping old_slot warm and untouched!
            candidate_state.seq = old_g.state.seq;
            let _ = applied_seq;
            let initial_status = if self.config.probation_requests > 0 {
                SlotStatus::Probation {
                    remaining: self.config.probation_requests,
                }
            } else {
                SlotStatus::Active
            };
            let in_probation = matches!(initial_status, SlotStatus::Probation { .. });
            let new_slot = Arc::new(VersionSlot::new(
                Arc::clone(&plan.candidate),
                candidate_state,
                initial_status,
                plan.reverse_migration.clone(),
            ));

            old_g.tracking_delta = false;
            let stale_delta = std::mem::take(&mut old_g.delta_ring);
            old_g.status = SlotStatus::WarmPrevious;
            let stale_journal = std::mem::take(&mut old_g.rollback_journal);
            old_g.rollback_journal_overflowed = false;
            old_g.post_swap_requests = 0;

            let old_prev = {
                let mut view = self
                    .active_view
                    .write()
                    .map_err(|_| LiveError::InternalPoisoned("active_view"))?;
                let evicted = view.previous.replace(Arc::clone(&old_slot));
                view.active = Arc::clone(&new_slot);
                evicted
            };
            drop(old_g);

            let cutover_pause_us = swap_t0.elapsed().as_micros() as u64;
            self.high_water_gen
                .fetch_max(new_meta.generation, Ordering::SeqCst);
            drop(stale_delta);
            drop(stale_journal);
            self.record_swap_pause(cutover_pause_us);

            // Drop the evicted grandparent slot cleanly outside any slot lock.
            if let Some(evicted) = old_prev {
                if let Ok(mut g) = evicted.inner.lock() {
                    g.status = SlotStatus::Retired;
                }
                drop(evicted);
            }

            // Phase 5: Optional post-swap canary probe while old_slot sits warm in `previous`.
            if let Some(ref probe) = plan.post_swap_probe {
                let probe_err = self.run_post_swap_probe(&new_slot, probe)?;
                if let Some(reason) = probe_err {
                    let (rb_pause_us, replayed) =
                        self.rollback_locked_to_previous(new_meta.generation, &reason)?;
                    self.bump_metric(|m| m.updates_rolled_back_post_swap += 1);
                    self.push_audit(UpdateAuditEntry {
                        kind: "rollback_post_swap".to_owned(),
                        from_gen: new_meta.generation,
                        to_gen: old_meta.generation,
                        pause_us: rb_pause_us,
                        detail: reason.clone(),
                    });
                    return Ok(UpdateOutcome::RolledBackPostSwap {
                        kept_gen: old_meta.generation,
                        faulted_gen: new_meta.generation,
                        cutover_pause_us,
                        rollback_pause_us: rb_pause_us,
                        replayed_probation: replayed,
                        reason,
                    });
                }
            }

            self.bump_metric(|m| m.updates_committed += 1);
            self.push_audit(UpdateAuditEntry {
                kind: "commit".to_owned(),
                from_gen: old_meta.generation,
                to_gen: new_meta.generation,
                pause_us: cutover_pause_us,
                detail: format!(
                    "proved={},migrated={},delta={}",
                    proof_summary.archives_proved, schema_changed, total_delta_replayed
                ),
            });
            return Ok(UpdateOutcome::Committed {
                from_gen: old_meta.generation,
                to_gen: new_meta.generation,
                recordings_proved: proof_summary.archives_proved,
                snapshot_pause_us: last_snapshot_pause_us,
                cutover_pause_us,
                migrated: schema_changed,
                delta_replayed: total_delta_replayed,
                in_probation,
            });
        }

        Err(self.reject_pre_swap(
            old_meta.generation,
            new_meta.generation,
            LiveError::CatchupFailed {
                attempts: self.config.max_catchup_rounds,
                reason: "delta ring overflowed repeatedly under load".to_owned(),
            },
        ))
    }

    /// Explicitly rolls back from the active version to the warm previous version without losing
    /// committed requests (via bounded journal replay or reverse migration converter).
    pub fn rollback(&self) -> Result<RollbackOutcome, LiveError> {
        let _swap_guard = self
            .swap_mu
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("swap_mu"))?;
        self.rollback_explicit_locked(false)
    }

    /// Explicitly rolls back to the warm previous version's untouched pre-swap snapshot,
    /// reporting how many post-swap requests were discarded.
    pub fn rollback_to_pre_swap_snapshot(&self) -> Result<RollbackOutcome, LiveError> {
        let _swap_guard = self
            .swap_mu
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("swap_mu"))?;
        self.rollback_explicit_locked(true)
    }

    fn rollback_on_fault(&self, bad_gen: u64, reason: &str) -> Result<(), LiveError> {
        let _swap_guard = self
            .swap_mu
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("swap_mu"))?;
        let active_gen = self.active_generation()?;
        if active_gen != bad_gen {
            // Another thread already rolled back this faulted generation (idempotent).
            return Ok(());
        }
        let prev_gen = self.previous_generation()?;
        let Some(kept_gen) = prev_gen else {
            return Err(LiveError::NoRollbackTarget);
        };
        let (rb_pause_us, replayed) = self.rollback_locked_to_previous(bad_gen, reason)?;
        self.bump_metric(|m| m.updates_rolled_back_post_swap += 1);
        self.push_audit(UpdateAuditEntry {
            kind: "rollback_post_swap".to_owned(),
            from_gen: bad_gen,
            to_gen: kept_gen,
            pause_us: rb_pause_us,
            detail: format!("replayed={replayed}; {reason}"),
        });
        Ok(())
    }

    fn rollback_locked_to_previous(
        &self,
        bad_gen: u64,
        _reason: &str,
    ) -> Result<(u64, usize), LiveError> {
        let rb_t0 = Instant::now();
        let (cur_slot, prev_slot) = {
            let view = self
                .active_view
                .read()
                .map_err(|_| LiveError::InternalPoisoned("active_view"))?;
            let Some(ref prev) = view.previous else {
                return Err(LiveError::NoRollbackTarget);
            };
            (Arc::clone(&view.active), Arc::clone(prev))
        };
        if cur_slot.generation() != bad_gen {
            return Ok((0, 0));
        }

        // Step 1: Lock current slot, mark RolledBack, extract bounded journal, drop lock!
        let (orig_status, journal, overflowed, bad_digest) = {
            let mut cur_g = cur_slot
                .inner
                .lock()
                .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
            let orig = cur_g.status;
            cur_g.status = SlotStatus::RolledBack;
            let j = std::mem::take(&mut cur_g.rollback_journal);
            let ov = cur_g.rollback_journal_overflowed;
            cur_g.rollback_journal_overflowed = false;
            (orig, j, ov, cur_slot.program.meta().content_sha256)
        };

        if overflowed {
            if let Ok(mut cur_g) = cur_slot.inner.lock() {
                cur_g.status = orig_status;
                cur_g.rollback_journal = journal;
                cur_g.rollback_journal_overflowed = true;
            }
            return Err(LiveError::RollbackDenied {
                reason: "probation/post-swap rollback journal overflowed".to_owned(),
            });
        }

        // Step 2: Lock warm previous slot, replay committed probation requests + verify invariants.
        let replayed = match self.replay_journal_onto_previous(&prev_slot, &journal) {
            Ok(count) => count,
            Err(err) => {
                if let Ok(mut cur_g) = cur_slot.inner.lock() {
                    cur_g.status = orig_status;
                    cur_g.rollback_journal = journal;
                }
                return Err(err);
            }
        };

        // Step 3: Publish restored warm slot, quarantine faulted digest, and clear `previous`.
        {
            let mut view = self
                .active_view
                .write()
                .map_err(|_| LiveError::InternalPoisoned("active_view"))?;
            view.active = Arc::clone(&prev_slot);
            view.previous = None;
        }
        self.quarantine_digest(bad_digest);
        let pause_us = rb_t0.elapsed().as_micros() as u64;
        self.record_rollback_pause(pause_us, false);
        Ok((pause_us, replayed))
    }

    fn replay_journal_onto_previous(
        &self,
        prev_slot: &Arc<VersionSlot>,
        journal: &[LiveRequest],
    ) -> Result<usize, LiveError> {
        let mut prev_g = prev_slot
            .inner
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
        let backup = prev_g.state.cow_checkpoint();
        let mut replayed = 0usize;
        for req in journal {
            let res = catch_unwind(AssertUnwindSafe(|| {
                prev_slot.program.handle(&mut prev_g.state, req)
            }));
            match res {
                Ok(RequestOutcome::Ok(_)) => {
                    prev_g.state.seq = prev_g.state.seq.saturating_add(1);
                    if let Err(err) =
                        catch_panic_result(|| prev_slot.program.validate_invariant(&prev_g.state))
                    {
                        let reason = match err {
                            Ok(e) => format!("invariant failed: {e}"),
                            Err(p) => format!("invariant panicked: {p}"),
                        };
                        prev_g.state = backup;
                        return Err(LiveError::RollbackReplayFailed {
                            target_gen: prev_slot.generation(),
                            request_id: req.request_id.clone(),
                            reason,
                        });
                    }
                    replayed += 1;
                }
                Ok(RequestOutcome::AppRejected(resp)) => {
                    prev_g.state = backup;
                    return Err(LiveError::RollbackReplayFailed {
                        target_gen: prev_slot.generation(),
                        request_id: req.request_id.clone(),
                        reason: format!(
                            "previous version rejected already-committed request with status {}: {}",
                            resp.status, resp.body
                        ),
                    });
                }
                Ok(RequestOutcome::Trap(e)) => {
                    prev_g.state = backup;
                    return Err(LiveError::RollbackReplayFailed {
                        target_gen: prev_slot.generation(),
                        request_id: req.request_id.clone(),
                        reason: e,
                    });
                }
                Err(p) => {
                    prev_g.state = backup;
                    return Err(LiveError::RollbackReplayFailed {
                        target_gen: prev_slot.generation(),
                        request_id: req.request_id.clone(),
                        reason: format!("panic: {}", panic_payload_string(p)),
                    });
                }
            }
        }
        prev_g.status = SlotStatus::Active;
        prev_g.rollback_journal.clear();
        prev_g.rollback_journal_overflowed = false;
        prev_g.post_swap_requests = 0;
        Ok(replayed)
    }

    fn rollback_explicit_locked(&self, allow_discard: bool) -> Result<RollbackOutcome, LiveError> {
        let rb_t0 = Instant::now();
        let (cur_slot, prev_slot) = {
            let view = self
                .active_view
                .read()
                .map_err(|_| LiveError::InternalPoisoned("active_view"))?;
            let Some(ref prev) = view.previous else {
                return Err(LiveError::NoRollbackTarget);
            };
            (Arc::clone(&view.active), Arc::clone(prev))
        };
        let from_gen = cur_slot.generation();
        let to_gen = prev_slot.generation();

        let (orig_status, journal, overflowed, post_swap_count, cur_state_snap, rev_mig) = {
            let mut cur_g = cur_slot
                .inner
                .lock()
                .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
            let needs_snap = cur_g.rollback_journal_overflowed && cur_slot.reverse_migration.is_some();
            if cur_g.rollback_journal_overflowed
                && cur_slot.reverse_migration.is_none()
                && !allow_discard
            {
                return Err(LiveError::RollbackDenied {
                    reason: format!(
                        "rollback journal overflowed after {} post-swap requests and no reverse migration was supplied",
                        cur_g.post_swap_requests
                    ),
                });
            }
            let snap = needs_snap.then(|| cur_g.state.cow_checkpoint());
            let j = std::mem::take(&mut cur_g.rollback_journal);
            let ov = cur_g.rollback_journal_overflowed;
            let count = cur_g.post_swap_requests;
            let orig = cur_g.status;
            cur_g.status = SlotStatus::RolledBack;
            (orig, j, ov, count, snap, cur_slot.reverse_migration.clone())
        };

        let mut replayed = 0usize;
        let mut used_reverse = false;
        let mut dropped = 0usize;

        if !overflowed {
            match self.replay_journal_onto_previous(&prev_slot, &journal) {
                Ok(count) => replayed = count,
                Err(err) => {
                    if let Ok(mut cur_g) = cur_slot.inner.lock() {
                        cur_g.status = orig_status;
                        cur_g.rollback_journal = journal;
                    }
                    return Err(err);
                }
            }
        } else {
            let mut prev_g = prev_slot
                .inner
                .lock()
                .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
            if let (Some(rev), Some(snap)) = (rev_mig, cur_state_snap) {
                let target_schema = prev_slot.program.meta().schema.clone();
                let mig_res = catch_panic_result(move || rev(&snap, &target_schema));
                let reverted = match mig_res {
                    Ok(st) => st,
                    Err(err) => {
                        let reason = match err {
                            Ok(e) => e,
                            Err(p) => format!("panic: {p}"),
                        };
                        drop(prev_g);
                        if let Ok(mut cur_g) = cur_slot.inner.lock() {
                            cur_g.status = orig_status;
                            cur_g.rollback_journal_overflowed = true;
                        }
                        return Err(LiveError::MigrationFailed {
                            from_gen,
                            to_gen,
                            reason,
                        });
                    }
                };
                if let Err(err) =
                    validate_state_against_schema(&reverted.values, &prev_slot.program.meta().schema)
                {
                    drop(prev_g);
                    if let Ok(mut cur_g) = cur_slot.inner.lock() {
                        cur_g.status = orig_status;
                        cur_g.rollback_journal_overflowed = true;
                    }
                    return Err(err);
                }
                let expected_epoch = prev_slot.program.meta().capability_epoch;
                if reverted.capability_epoch != expected_epoch {
                    drop(prev_g);
                    if let Ok(mut cur_g) = cur_slot.inner.lock() {
                        cur_g.status = orig_status;
                        cur_g.rollback_journal_overflowed = true;
                    }
                    return Err(LiveError::EpochMismatch {
                        expected: expected_epoch,
                        actual: reverted.capability_epoch,
                    });
                }
                if let Err(err) =
                    catch_panic_result(|| prev_slot.program.validate_invariant(&reverted))
                {
                    let reason = match err {
                        Ok(e) => e,
                        Err(p) => format!("panic: {p}"),
                    };
                    drop(prev_g);
                    if let Ok(mut cur_g) = cur_slot.inner.lock() {
                        cur_g.status = orig_status;
                        cur_g.rollback_journal_overflowed = true;
                    }
                    return Err(LiveError::InvariantFailed {
                        generation: to_gen,
                        reason,
                    });
                }
                prev_g.state = reverted;
                used_reverse = true;
            } else {
                dropped = post_swap_count as usize;
            }
            prev_g.status = SlotStatus::Active;
            prev_g.rollback_journal.clear();
            prev_g.rollback_journal_overflowed = false;
            prev_g.post_swap_requests = 0;
        }

        {
            let mut view = self
                .active_view
                .write()
                .map_err(|_| LiveError::InternalPoisoned("active_view"))?;
            view.active = Arc::clone(&prev_slot);
            view.previous = None;
        }
        let pause_us = rb_t0.elapsed().as_micros() as u64;
        self.record_rollback_pause(pause_us, true);
        self.push_audit(UpdateAuditEntry {
            kind: "rollback_explicit".to_owned(),
            from_gen,
            to_gen,
            pause_us,
            detail: format!("replayed={replayed},reverse={used_reverse},dropped={dropped}"),
        });
        Ok(RollbackOutcome {
            from_gen,
            to_gen,
            rollback_pause_us: pause_us,
            replayed_requests: replayed,
            used_reverse_migration: used_reverse,
            dropped_requests: dropped,
        })
    }

    fn run_post_swap_probe(
        &self,
        new_slot: &Arc<VersionSlot>,
        probe: &LiveRequest,
    ) -> Result<Option<String>, LiveError> {
        let mut g = new_slot
            .inner
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("slot.inner"))?;
        let mut probe_clone;
        let target_state = if probe.is_write {
            &mut g.state
        } else {
            probe_clone = g.state.cow_checkpoint();
            &mut probe_clone
        };
        let backup = probe.is_write.then(|| target_state.cow_checkpoint());
        let call = catch_unwind(AssertUnwindSafe(|| {
            new_slot.program.handle(target_state, probe)
        }));
        match call {
            Ok(RequestOutcome::Ok(_)) => {
                let inv = catch_panic_result(|| new_slot.program.validate_invariant(target_state));
                if let Err(err) = inv {
                    if let Some(prev) = backup {
                        g.state = prev;
                    }
                    let msg = match err {
                        Ok(e) => format!("post-swap canary invariant failed: {e}"),
                        Err(p) => format!("post-swap canary invariant panicked: {p}"),
                    };
                    return Ok(Some(msg));
                }
                if probe.is_write {
                    // Reuse `record_commit_in_slot` so journal cap and overflow flag are enforced
                    // identically for canary writes (including when `max_rollback_journal == 0`).
                    self.record_commit_in_slot(&mut g, probe, false);
                }
                Ok(None)
            }
            Ok(RequestOutcome::AppRejected(resp)) => Ok(Some(format!(
                "post-swap canary rejected with status {}: {}",
                resp.status, resp.body
            ))),
            Ok(RequestOutcome::Trap(reason)) => {
                if let Some(prev) = backup {
                    g.state = prev;
                }
                Ok(Some(format!("post-swap canary trapped: {reason}")))
            }
            Err(p) => {
                if let Some(prev) = backup {
                    g.state = prev;
                }
                Ok(Some(format!(
                    "post-swap canary panicked: {}",
                    panic_payload_string(p)
                )))
            }
        }
    }

    fn prepare_candidate_state(
        &self,
        from_gen: u64,
        to_gen: u64,
        new_schema: &StateSchema,
        base_snap: &LiveState,
        migration: Option<&MigrationFn>,
        candidate: &dyn LiveProgram,
    ) -> Result<LiveState, LiveError> {
        let mut next_state = if let Some(mig) = migration {
            let mig_fn = Arc::clone(mig);
            let old_ref = base_snap;
            let schema_clone = new_schema.clone();
            match catch_panic_result(|| mig_fn(old_ref, &schema_clone)) {
                Ok(st) => st,
                Err(Ok(reason)) => {
                    return Err(LiveError::MigrationFailed {
                        from_gen,
                        to_gen,
                        reason,
                    });
                }
                Err(Err(payload)) => {
                    return Err(LiveError::MigrationPanicked {
                        from_gen,
                        to_gen,
                        payload,
                    });
                }
            }
        } else {
            let mut cloned = LiveState {
                schema: new_schema.clone(),
                values: base_snap.values.clone(),
                heap: base_snap.heap.clone(),
                seq: base_snap.seq,
                capability_epoch: base_snap.capability_epoch,
                vm_snapshot: base_snap.vm_snapshot.clone(),
            };
            cloned.schema.generation = new_schema.generation;
            cloned
        };

        next_state.schema = new_schema.clone();
        validate_state_against_schema(&next_state.values, new_schema)?;
        if next_state.capability_epoch != candidate.meta().capability_epoch {
            return Err(LiveError::EpochMismatch {
                expected: candidate.meta().capability_epoch,
                actual: next_state.capability_epoch,
            });
        }

        if let Err(err) = catch_panic_result(|| candidate.init_check(&next_state)) {
            let reason = match err {
                Ok(e) => e,
                Err(p) => format!("panic: {p}"),
            };
            return Err(LiveError::InitFailed { to_gen, reason });
        }
        if let Err(err) = catch_panic_result(|| candidate.validate_invariant(&next_state)) {
            let reason = match err {
                Ok(e) => e,
                Err(p) => format!("panic: {p}"),
            };
            return Err(LiveError::InvariantFailed {
                generation: to_gen,
                reason,
            });
        }
        Ok(next_state)
    }

    fn replay_delta_req(
        &self,
        from_gen: u64,
        to_gen: u64,
        candidate: &dyn LiveProgram,
        state: &mut LiveState,
        req: &LiveRequest,
    ) -> Result<(), LiveError> {
        let res = catch_unwind(AssertUnwindSafe(|| candidate.handle(state, req)));
        match res {
            Ok(RequestOutcome::Ok(_)) => {
                state.seq = state.seq.saturating_add(1);
                if let Err(err) = catch_panic_result(|| candidate.validate_invariant(state)) {
                    let reason = match err {
                        Ok(e) => format!("invariant failed: {e}"),
                        Err(p) => format!("invariant panicked: {p}"),
                    };
                    return Err(LiveError::DeltaTrap {
                        from_gen,
                        to_gen,
                        request_id: req.request_id.clone(),
                        reason,
                    });
                }
                Ok(())
            }
            Ok(RequestOutcome::AppRejected(resp)) => Err(LiveError::DeltaTrap {
                from_gen,
                to_gen,
                request_id: req.request_id.clone(),
                reason: format!(
                    "candidate rejected already-committed delta request with status {}: {}",
                    resp.status, resp.body
                ),
            }),
            Ok(RequestOutcome::Trap(reason)) => Err(LiveError::DeltaTrap {
                from_gen,
                to_gen,
                request_id: req.request_id.clone(),
                reason,
            }),
            Err(p) => Err(LiveError::DeltaTrap {
                from_gen,
                to_gen,
                request_id: req.request_id.clone(),
                reason: format!("panic: {}", panic_payload_string(p)),
            }),
        }
    }

    fn wait_for_probation_settle(&self) -> Result<(), LiveError> {
        let deadline = Instant::now() + Duration::from_millis(self.config.probation_wait_timeout_ms);
        loop {
            let status = self.active_status()?;
            if !matches!(status, SlotStatus::Probation { .. }) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(LiveError::RollbackDenied {
                    reason: "active version is still in probation window".to_owned(),
                });
            }
            thread::sleep(Duration::from_micros(100));
        }
    }

    fn stop_delta_tracking(&self, slot: &Arc<VersionSlot>) {
        if let Ok(mut g) = slot.inner.lock() {
            g.tracking_delta = false;
            g.delta_overflowed = false;
            g.delta_ring.clear();
        }
    }

    fn load_active_slot(&self) -> Result<Arc<VersionSlot>, LiveError> {
        let view = self
            .active_view
            .read()
            .map_err(|_| LiveError::InternalPoisoned("active_view"))?;
        Ok(Arc::clone(&view.active))
    }

    fn is_faulted(&self, digest: &[u8; 32]) -> Result<bool, LiveError> {
        let q = self
            .faulted_mu
            .lock()
            .map_err(|_| LiveError::InternalPoisoned("faulted_mu"))?;
        Ok(q.contains(digest))
    }

    fn quarantine_digest(&self, digest: [u8; 32]) {
        if let Ok(mut q) = self.faulted_mu.lock() {
            q.insert(digest);
        }
    }

    fn record_swap_pause(&self, pause_us: u64) {
        self.bump_metric(|m| {
            m.swap_pauses.push(pause_us);
            if pause_us > self.config.max_pause_budget_us {
                m.swap_pause_violations += 1;
            }
        });
    }

    fn record_rollback_pause(&self, pause_us: u64, explicit: bool) {
        self.bump_metric(|m| {
            if explicit {
                m.explicit_rollbacks += 1;
            }
            m.rollback_pauses.push(pause_us);
            if pause_us > self.config.max_pause_budget_us {
                m.swap_pause_violations += 1;
            }
        });
    }

    fn reject_pre_swap(&self, from_gen: u64, to_gen: u64, err: LiveError) -> LiveError {
        self.bump_metric(|m| m.updates_rejected_pre_swap += 1);
        self.push_audit(UpdateAuditEntry {
            kind: "reject_pre_swap".to_owned(),
            from_gen,
            to_gen,
            pause_us: 0,
            detail: err.to_string(),
        });
        err
    }

    fn bump_metric<F: FnOnce(&mut MetricsInner)>(&self, f: F) {
        if let Ok(mut m) = self.metrics_mu.lock() {
            f(&mut m);
        }
    }

    fn push_audit(&self, entry: UpdateAuditEntry) {
        if self.config.max_history_events == 0 {
            return;
        }
        if let Ok(mut log) = self.audit_mu.lock() {
            while log.len() >= self.config.max_history_events {
                log.pop_front();
            }
            log.push_back(entry);
        }
    }
}
