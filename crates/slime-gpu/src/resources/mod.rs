//! Device buffer ownership and lifecycle tracker across queues, command encoders,
//! submissions, fences, staging transfers, host maps, cancellation, device loss,
//! and generational slot reuse.
//!
//! Core guarantees:
//! - Every buffer handle, encoder, submission, fence token, host map, and readback
//!   is stamped with its [`DeviceEpoch`] (and buffer generation where applicable).
//! - Disjoint byte spans and disjoint SoA columns may run concurrently on one queue
//!   or across queues, and may be host-mapped/written concurrently on non-overlapping spans.
//! - Host writes/maps before fence completion, overlapping writable bindings,
//!   cross-queue unordered write conflicts, stale/reused handles, and readbacks
//!   from abandoned or lost generations fail deterministically with structured codes.
//! - Physical buffer memory is released only after both the caller releases its handle
//!   and the last real consumer (encoder, in-flight or retiring cancelled submission,
//!   host map, or live readback) finishes.
//! - Cancelled fence history is stored as merged inclusive intervals so repeated
//!   cancellation cycles use bounded O(1) tracking memory.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{GpuError, GpuErrorKind};
use crate::exclusivity::{GpuAccessMode, GpuHazardKind, GpuResourceHazard};

mod host_recovery;
mod submit;

/// Device lifetime epoch, incremented on each [`GpuResourceTracker::recover_device`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceEpoch(pub u64);

/// Logical hardware queue identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QueueId(pub u32);

/// Opaque command encoder identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EncoderId(pub u64);

/// Generational handle to an allocated device or staging buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceBufferHandle {
    /// Physical pool slot index.
    pub id: u32,
    /// Strictly increasing generation assigned to this allocation.
    pub generation: u64,
    /// Device epoch that owns this buffer.
    pub epoch: DeviceEpoch,
}

/// Monotonic timeline fence token produced by [`GpuResourceTracker::submit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FenceToken {
    /// Queue whose timeline carries this fence value.
    pub queue: QueueId,
    /// Positive monotonic fence value on `queue`.
    pub value: u64,
    /// Device epoch that issued this fence.
    pub epoch: DeviceEpoch,
}

/// Handle identifying one submitted command buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubmissionHandle {
    /// Unique submission identifier within this tracker.
    pub id: u64,
    /// Queue fence token signaled when this submission retires.
    pub fence: FenceToken,
}

/// Access mode for a host buffer mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostMapAccess {
    /// Shared CPU read mapping (conflicts only with GPU/host writes).
    Read,
    /// Exclusive CPU write mapping (conflicts with any overlapping GPU/host access).
    Write,
}

/// Handle to an active host mapping over a validated buffer span.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HostMapHandle {
    /// Unique mapping identifier.
    pub id: u64,
    /// Backing buffer handle.
    pub buffer: DeviceBufferHandle,
    /// Mapped byte span.
    pub span: ByteSpan,
    /// Read vs exclusive write mode.
    pub access: HostMapAccess,
}

/// Handle to an in-flight or ready readback bound to a specific submission generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ReadbackHandle {
    /// Unique readback identifier.
    pub id: u64,
    /// Buffer handle from which bytes will be read back.
    pub buffer: DeviceBufferHandle,
    /// Byte span requested for readback.
    pub span: ByteSpan,
    /// Submission whose completion authorizes this readback.
    pub submission: SubmissionHandle,
}

/// Classification of a staged buffer copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransferKind {
    /// Staging/shared source copied into a destination buffer.
    Upload,
    /// Device buffer copied into a staging/readback destination.
    Readback,
    /// Device-to-device copy.
    DeviceCopy,
}

/// Backing memory residency class for a buffer allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemoryKind {
    /// Device-local memory (not directly host-mappable).
    DeviceLocal,
    /// Host-visible upload staging buffer.
    StagingUpload,
    /// Host-visible readback staging buffer.
    StagingReadback,
    /// Unified host/device memory.
    Shared,
}

/// Usage bitflags declared at buffer allocation time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct BufferUsage(pub u32);

impl BufferUsage {
    /// Usable as a shader `@storage` buffer.
    pub const STORAGE: Self = Self(1 << 0);
    /// Usable as a shader `@uniform` buffer.
    pub const UNIFORM: Self = Self(1 << 1);
    /// Usable as the source of a copy/staging transfer.
    pub const COPY_SRC: Self = Self(1 << 2);
    /// Usable as the destination of a copy/staging transfer.
    pub const COPY_DST: Self = Self(1 << 3);
    /// Usable for host read mapping.
    pub const MAP_READ: Self = Self(1 << 4);
    /// Usable for host write mapping.
    pub const MAP_WRITE: Self = Self(1 << 5);
    /// Usable for direct `host_write` updates.
    pub const HOST_WRITE: Self = Self(1 << 6);
    /// Usable directly as a render-pass vertex or instance buffer.
    pub const VERTEX: Self = Self(1 << 7);
    /// Usable as an indirect compute or draw argument buffer.
    pub const INDIRECT: Self = Self(1 << 8);

    /// Combine two usage masks.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// True when all flags in `flag` are set.
    pub const fn contains(self, flag: Self) -> bool {
        (self.0 & flag.0) == flag.0
    }
}

/// Allocation descriptor for a tracked device or staging buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BufferDesc {
    /// Human-readable label for diagnostics.
    pub label: String,
    /// Allocation size in bytes (must be non-zero).
    pub byte_size: u64,
    /// Legal usage flags.
    pub usage: BufferUsage,
    /// Backing residency class.
    pub memory: MemoryKind,
}

/// Half-open byte span `[offset, offset + len)` within a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ByteSpan {
    /// Start offset in bytes.
    pub offset: u64,
    /// Length in bytes.
    pub len: u64,
}

impl ByteSpan {
    /// Construct a byte span `[offset, offset + len)`.
    pub const fn new(offset: u64, len: u64) -> Self {
        Self { offset, len }
    }

    /// Construct a span covering an entire buffer of `byte_size` bytes.
    pub const fn whole(byte_size: u64) -> Self {
        Self {
            offset: 0,
            len: byte_size,
        }
    }

    /// True when this span covers zero bytes.
    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    /// Exclusive end offset, returning `None` on `u64` overflow.
    pub fn end(self) -> Option<u64> {
        self.offset.checked_add(self.len)
    }

    /// True when `self` and `other` share at least one byte (overflow-safe).
    pub fn overlaps(self, other: Self) -> bool {
        if self.len == 0 || other.len == 0 {
            return false;
        }
        match (self.end(), other.end()) {
            (Some(ae), Some(be)) => self.offset < be && other.offset < ae,
            _ => true,
        }
    }

    /// True when `self` fully contains `inner`.
    pub fn contains(self, inner: Self) -> bool {
        match (self.end(), inner.end()) {
            (Some(se), Some(ie)) => inner.offset >= self.offset && ie <= se,
            _ => false,
        }
    }

    fn validate_within(self, byte_size: u64, context: &str) -> Result<(), GpuError> {
        let Some(end) = self.end() else {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                context,
                format!(
                    "byte span overflow: offset {} + len {}",
                    self.offset, self.len
                ),
            ));
        };
        if end > byte_size {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                context,
                format!(
                    "byte span [{}, {}) exceeds buffer size {byte_size}",
                    self.offset, end
                ),
            ));
        }
        Ok(())
    }
}

/// Subresource view targeted by a dispatch binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SubresourceSpan {
    /// Entire buffer.
    Whole,
    /// One SoA column, optionally narrowed to a byte span.
    Column {
        /// Zero-based column index.
        column_index: u32,
        /// Optional sub-range within the column (`None` covers the entire column).
        range: Option<ByteSpan>,
    },
    /// Raw byte span inside the buffer.
    Bytes(ByteSpan),
}

impl SubresourceSpan {
    /// True when `self` and `other` may share any byte.
    pub fn overlaps(self, other: Self) -> bool {
        if self.is_empty() || other.is_empty() {
            return false;
        }
        match (self, other) {
            (Self::Whole, _) | (_, Self::Whole) => true,
            (
                Self::Column {
                    column_index: a,
                    range: ra,
                },
                Self::Column {
                    column_index: b,
                    range: rb,
                },
            ) => {
                if a != b {
                    return false;
                }
                match (ra, rb) {
                    (Some(x), Some(y)) => x.overlaps(y),
                    _ => true,
                }
            }
            (Self::Bytes(a), Self::Bytes(b)) => a.overlaps(b),
            (Self::Column { .. }, Self::Bytes(_)) | (Self::Bytes(_), Self::Column { .. }) => true,
        }
    }

    /// True when `self` fully covers every byte of `inner`.
    pub fn covers(self, inner: Self) -> bool {
        if inner.is_empty() {
            return true;
        }
        match (self, inner) {
            (Self::Whole, _) => true,
            (
                Self::Column {
                    column_index: a,
                    range: ra,
                },
                Self::Column {
                    column_index: b,
                    range: rb,
                },
            ) => {
                if a != b {
                    return false;
                }
                match (ra, rb) {
                    (None, _) => true,
                    (Some(x), Some(y)) => x.contains(y),
                    (Some(_), None) => false,
                }
            }
            (Self::Bytes(a), Self::Bytes(b)) => a.contains(b),
            _ => false,
        }
    }

    /// Return the uncovered remainder after settling `covered` with a barrier.
    pub(crate) fn subtract(self, covered: Self) -> Vec<Self> {
        if !self.overlaps(covered) {
            return vec![self];
        }
        if covered.covers(self) {
            return Vec::new();
        }
        match (self, covered) {
            (Self::Bytes(a), Self::Bytes(b)) => subtract_byte_span(a, b)
                .into_iter()
                .map(Self::Bytes)
                .collect(),
            (
                Self::Column {
                    column_index: a,
                    range: Some(ra),
                },
                Self::Column {
                    column_index: b,
                    range: Some(rb),
                },
            ) if a == b => subtract_byte_span(ra, rb)
                .into_iter()
                .map(|r| Self::Column {
                    column_index: a,
                    range: Some(r),
                })
                .collect(),
            _ => vec![self],
        }
    }

    fn is_empty(self) -> bool {
        matches!(
            self,
            Self::Bytes(ByteSpan { len: 0, .. })
                | Self::Column {
                    range: Some(ByteSpan { len: 0, .. }),
                    ..
                }
        )
    }

    fn validate_within(self, byte_size: u64, context: &str) -> Result<(), GpuError> {
        match self {
            Self::Whole => Ok(()),
            Self::Bytes(span)
            | Self::Column {
                range: Some(span), ..
            } => span.validate_within(byte_size, context),
            Self::Column { range: None, .. } => Ok(()),
        }
    }
}

/// One resource binding encoded into a dispatch command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SubmissionBinding {
    /// Generational buffer handle.
    pub buffer: DeviceBufferHandle,
    /// Targeted span or SoA column.
    pub span: SubresourceSpan,
    /// Shader `@group(n)`.
    pub group: u32,
    /// Shader `@binding(n)`.
    pub binding: u32,
    /// Requested access mode.
    pub access: GpuAccessMode,
}

/// Report returned when a command encoder is successfully submitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmissionReport {
    /// Submitted handle carrying the queue fence token.
    pub submission: SubmissionHandle,
    /// Intra-encoder RAW/WAR/WAW hazards resolved before execution.
    pub hazards: Vec<GpuResourceHazard>,
}

/// Report returned when a queue fence advances.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompletionReport {
    /// Normal submissions retired by this fence update.
    pub retired_completed: Vec<SubmissionHandle>,
    /// Previously cancelled submissions whose hardware ownership just retired.
    pub retired_abandoned: Vec<SubmissionHandle>,
    /// Buffer slots physically freed once their last real consumer retired.
    pub freed_buffers: Vec<DeviceBufferHandle>,
}

/// Report returned when cancelling an in-flight submission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CancelReport {
    /// Abandoned submission handle.
    pub submission: SubmissionHandle,
    /// Downstream dependent submissions transitively invalidated.
    pub cascaded_submissions: Vec<SubmissionHandle>,
    /// Number of pending readback handles invalidated immediately.
    pub invalidated_readbacks: usize,
    /// Bytes still awaiting hardware fence retirement before physical reuse.
    pub retiring_bytes: u64,
}

/// Report returned when the device transitions into the lost state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceLossReport {
    /// Epoch that was lost.
    pub lost_epoch: DeviceEpoch,
    /// In-flight submissions transitioned to abandoned.
    pub abandoned_submissions: usize,
    /// Active host mappings invalidated.
    pub invalidated_maps: usize,
    /// Total live device bytes orphaned by the lost context.
    pub orphaned_bytes: u64,
}

/// Report returned after recovering to a fresh device epoch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceRecoveryReport {
    /// Previous lost epoch.
    pub lost_epoch: DeviceEpoch,
    /// Newly active epoch.
    pub new_epoch: DeviceEpoch,
    /// Orphaned bytes reclaimed when the lost context was torn down.
    pub reclaimed_bytes: u64,
}

/// Exact blockers governing when CPU mutation of a buffer span becomes legal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CpuMutationReadiness {
    /// Active non-abandoned submission fences that must complete first.
    pub blocking_fences: Vec<FenceToken>,
    /// Cancelled submissions still retiring on hardware before reuse is safe.
    pub blocking_abandoned: Vec<FenceToken>,
    /// Open unsubmitted encoders holding references to an overlapping span.
    pub blocking_encoders: Vec<EncoderId>,
    /// Active host mappings overlapping the queried span.
    pub blocking_maps: Vec<u64>,
    /// Unconsumed live readbacks overlapping the queried span.
    pub blocking_readbacks: Vec<u64>,
    /// True if the device is currently lost.
    pub device_lost: bool,
}

impl CpuMutationReadiness {
    /// True when CPU mutation of the queried span is legal right now.
    pub fn is_legal_now(&self) -> bool {
        !self.device_lost
            && self.blocking_fences.is_empty()
            && self.blocking_abandoned.is_empty()
            && self.blocking_encoders.is_empty()
            && self.blocking_maps.is_empty()
            && self.blocking_readbacks.is_empty()
    }
}

/// Snapshot of live allocations, consumer retention, and memory accounting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceStats {
    /// Current device epoch.
    pub epoch: DeviceEpoch,
    /// True while the current epoch is lost and awaiting recovery.
    pub device_lost: bool,
    /// Buffers still held by a live caller handle.
    pub live_buffers: usize,
    /// Buffers released by caller but retained by real active consumers.
    pub pending_release_buffers: usize,
    /// Reusable freed slots currently waiting in the pool.
    pub free_pool_slots: usize,
    /// Total allocated slots ever created in the current epoch.
    pub slot_table_len: usize,
    /// Bytes held by caller-live buffers.
    pub active_bytes: u64,
    /// Bytes retained solely by active consumers after caller release.
    pub pending_release_bytes: u64,
    /// Subset of `live_bytes` pinned by retiring cancelled submissions.
    pub retiring_abandoned_bytes: u64,
    /// Historical high-water mark of `active_bytes + pending_release_bytes`.
    pub peak_bytes: u64,
    /// Configured memory ceiling in bytes.
    pub budget_bytes: u64,
    /// Live non-abandoned in-flight submissions.
    pub active_submissions: usize,
    /// Cancelled submissions awaiting hardware fence retirement.
    pub retiring_submissions: usize,
    /// Active host mappings.
    pub active_maps: usize,
    /// Active unconsumed non-abandoned readbacks.
    pub active_readbacks: usize,
    /// Open unsubmitted encoders.
    pub active_encoders: usize,
    /// Monotonic count of successful allocations.
    pub total_allocations: u64,
    /// Monotonic count of physical buffer frees.
    pub total_frees: u64,
    /// Monotonic count of cancelled submissions/encoders.
    pub total_cancellations: u64,
    /// Monotonic count of device loss events.
    pub total_device_losses: u64,
    /// Monotonic count of slot reuses with bumped generation.
    pub total_generation_reuses: u64,
    /// Number of merged fence intervals tracking abandoned submissions.
    pub abandoned_fence_intervals: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum ConsumerKey {
    Encoder(u64),
    Submission(u64),
    HostMap(u64),
    Readback(u64),
}

struct BufferSlot {
    next_generation: u64,
    retired: bool,
    live: Option<LiveBuffer>,
}

struct LiveBuffer {
    desc: BufferDesc,
    generation: u64,
    epoch: DeviceEpoch,
    caller_live: bool,
    consumers: BTreeSet<ConsumerKey>,
}

struct QueueState {
    next_fence: u64,
    completed_fence: u64,
}

impl Default for QueueState {
    fn default() -> Self {
        Self {
            next_fence: 1,
            completed_fence: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct EncodedAccess {
    buffer: DeviceBufferHandle,
    span: SubresourceSpan,
    access: GpuAccessMode,
}

struct EncoderRecord {
    queue: QueueId,
    epoch: DeviceEpoch,
    accesses: Vec<EncodedAccess>,
    hazards: Vec<GpuResourceHazard>,
    written_since_barrier: Vec<(u32, SubresourceSpan)>,
    read_since_barrier: Vec<(u32, SubresourceSpan)>,
    touched_buffers: BTreeSet<u32>,
}

struct SubmissionRecord {
    handle: SubmissionHandle,
    frontier: BTreeMap<QueueId, u64>,
    accesses: Vec<EncodedAccess>,
    touched_buffers: BTreeSet<u32>,
    abandoned: bool,
}

struct HostMapRecord {
    handle: HostMapHandle,
    released_on_loss: bool,
}

const MAX_ABANDONED_INTERVALS: usize = 64;
const MAX_RECENT_COMPLETED: usize = 256;

struct ReadbackRecord {
    buffer: DeviceBufferHandle,
    span: ByteSpan,
    submission: SubmissionHandle,
}

/// Deterministic GPU buffer ownership and lifecycle state machine.
pub struct GpuResourceTracker {
    epoch: DeviceEpoch,
    lost_reason: Option<String>,
    budget_bytes: u64,
    live_bytes: u64,
    peak_bytes: u64,
    slots: Vec<BufferSlot>,
    free_slots: Vec<u32>,
    queues: BTreeMap<QueueId, QueueState>,
    encoders: BTreeMap<u64, EncoderRecord>,
    submissions: BTreeMap<u64, SubmissionRecord>,
    host_maps: BTreeMap<u64, HostMapRecord>,
    readbacks: BTreeMap<u64, ReadbackRecord>,
    abandoned_fences: BTreeMap<QueueId, Vec<(u64, u64)>>,
    abandoned_watermarks: BTreeMap<QueueId, u64>,
    recent_completed_submissions: std::collections::VecDeque<SubmissionHandle>,
    next_encoder_id: u64,
    next_submission_id: u64,
    next_map_id: u64,
    next_readback_id: u64,
    total_allocations: u64,
    total_frees: u64,
    total_cancellations: u64,
    total_device_losses: u64,
    total_generation_reuses: u64,
}

impl GpuResourceTracker {
    /// Create a fresh tracker enforcing `budget_bytes` across live and retained memory.
    pub fn new(budget_bytes: u64) -> Self {
        Self {
            epoch: DeviceEpoch(1),
            lost_reason: None,
            budget_bytes,
            live_bytes: 0,
            peak_bytes: 0,
            slots: Vec::new(),
            free_slots: Vec::new(),
            queues: BTreeMap::new(),
            encoders: BTreeMap::new(),
            submissions: BTreeMap::new(),
            host_maps: BTreeMap::new(),
            readbacks: BTreeMap::new(),
            abandoned_fences: BTreeMap::new(),
            abandoned_watermarks: BTreeMap::new(),
            recent_completed_submissions: std::collections::VecDeque::new(),
            next_encoder_id: 1,
            next_submission_id: 1,
            next_map_id: 1,
            next_readback_id: 1,
            total_allocations: 0,
            total_frees: 0,
            total_cancellations: 0,
            total_device_losses: 0,
            total_generation_reuses: 0,
        }
    }

    /// Current active device epoch.
    pub fn epoch(&self) -> DeviceEpoch {
        self.epoch
    }

    /// Completed fence value observed on `queue` in the current epoch.
    pub fn completed_fence(&self, queue: QueueId) -> u64 {
        self.queues
            .get(&queue)
            .map_or(0, |q| q.completed_fence)
    }

    /// Snapshot live memory, consumer, and pool accounting.
    pub fn stats(&self) -> ResourceStats {
        let mut live_buffers = 0usize;
        let mut pending_release_buffers = 0usize;
        let mut active_bytes = 0u64;
        let mut pending_release_bytes = 0u64;
        for slot in &self.slots {
            if let Some(buf) = &slot.live {
                if buf.caller_live {
                    live_buffers += 1;
                    active_bytes += buf.desc.byte_size;
                } else {
                    pending_release_buffers += 1;
                    pending_release_bytes += buf.desc.byte_size;
                }
            }
        }
        let mut retiring_abandoned_ids = BTreeSet::new();
        let mut active_submissions = 0usize;
        let mut retiring_submissions = 0usize;
        for sub in self.submissions.values() {
            if sub.abandoned {
                retiring_submissions += 1;
                retiring_abandoned_ids.extend(sub.touched_buffers.iter().copied());
            } else {
                active_submissions += 1;
            }
        }
        let retiring_abandoned_bytes = retiring_abandoned_ids
            .into_iter()
            .filter_map(|id| self.slots.get(id as usize)?.live.as_ref())
            .map(|b| b.desc.byte_size)
            .sum();
        let abandoned_fence_intervals =
            self.abandoned_fences.values().map(Vec::len).sum();
        ResourceStats {
            epoch: self.epoch,
            device_lost: self.lost_reason.is_some(),
            live_buffers,
            pending_release_buffers,
            free_pool_slots: self.free_slots.len(),
            slot_table_len: self.slots.len(),
            active_bytes,
            pending_release_bytes,
            retiring_abandoned_bytes,
            peak_bytes: self.peak_bytes,
            budget_bytes: self.budget_bytes,
            active_submissions,
            retiring_submissions,
            active_maps: self.host_maps.len(),
            active_readbacks: self.readbacks.len(),
            active_encoders: self.encoders.len(),
            total_allocations: self.total_allocations,
            total_frees: self.total_frees,
            total_cancellations: self.total_cancellations,
            total_device_losses: self.total_device_losses,
            total_generation_reuses: self.total_generation_reuses,
            abandoned_fence_intervals,
        }
    }

    /// Allocate a tracked buffer, reusing a free pool slot with a strictly bumped generation.
    pub fn allocate_buffer(&mut self, desc: BufferDesc) -> Result<DeviceBufferHandle, GpuError> {
        self.ensure_device_alive(&desc.label)?;
        if desc.byte_size == 0 {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                &desc.label,
                "device buffer byte_size must be greater than zero",
            ));
        }
        let new_live = self.live_bytes.checked_add(desc.byte_size).ok_or_else(|| {
            GpuError::with_context(
                GpuErrorKind::OutOfMemory,
                &desc.label,
                "device memory accounting overflow",
            )
        })?;
        if new_live > self.budget_bytes {
            return Err(GpuError::with_context(
                GpuErrorKind::OutOfMemory,
                &desc.label,
                format!(
                    "allocation of {} bytes exceeds device budget {} bytes ({} bytes in use)",
                    desc.byte_size, self.budget_bytes, self.live_bytes
                ),
            ));
        }
        let (id, generation, reused) = if let Some(slot_id) = self.free_slots.pop() {
            let slot = &mut self.slots[slot_id as usize];
            let generation = slot.next_generation;
            match generation.checked_add(1) {
                Some(next) => slot.next_generation = next,
                None => slot.retired = true,
            }
            (slot_id, generation, true)
        } else {
            let slot_id = u32::try_from(self.slots.len()).map_err(|_| {
                GpuError::with_context(
                    GpuErrorKind::OutOfMemory,
                    &desc.label,
                    "buffer slot table exhausted",
                )
            })?;
            self.slots.push(BufferSlot {
                next_generation: 2,
                retired: false,
                live: None,
            });
            (slot_id, 1, false)
        };
        self.live_bytes = new_live;
        self.peak_bytes = self.peak_bytes.max(new_live);
        self.total_allocations += 1;
        if reused {
            self.total_generation_reuses += 1;
        }
        let epoch = self.epoch;
        self.slots[id as usize].live = Some(LiveBuffer {
            desc,
            generation,
            epoch,
            caller_live: true,
            consumers: BTreeSet::new(),
        });
        Ok(DeviceBufferHandle {
            id,
            generation,
            epoch,
        })
    }

    /// True while `handle` still has live backing storage (caller-live or active consumers).
    pub fn is_buffer_retained(&self, handle: DeviceBufferHandle) -> bool {
        self.slots
            .get(handle.id as usize)
            .and_then(|s| s.live.as_ref())
            .is_some_and(|b| b.epoch == handle.epoch && b.generation == handle.generation)
    }

    /// Return the descriptor for a live caller-owned buffer handle.
    pub fn buffer_desc(&self, handle: DeviceBufferHandle) -> Result<&BufferDesc, GpuError> {
        self.validate_live_handle(handle, "buffer_desc")
    }

    /// Release the caller's ownership of `handle`.
    ///
    /// Immediately invalidates `handle` for new operations (`E_GPU_STALE_HANDLE`), while
    /// keeping physical storage allocated until the last real consumer finishes.
    pub fn release_buffer(&mut self, handle: DeviceBufferHandle) -> Result<bool, GpuError> {
        self.validate_live_handle(handle, "release_buffer")?;
        let slot = &mut self.slots[handle.id as usize];
        let buf = slot.live.as_mut().expect("validated live buffer");
        buf.caller_live = false;
        Ok(self.try_free_slot(handle.id).is_some())
    }

}

impl GpuResourceTracker {
    fn ensure_device_alive(&self, context: &str) -> Result<(), GpuError> {
        if let Some(reason) = &self.lost_reason {
            return Err(GpuError::with_context(
                GpuErrorKind::DeviceLost,
                context,
                format!("device epoch {} lost: {reason}", self.epoch.0),
            ));
        }
        Ok(())
    }

    fn validate_encoder(&self, encoder: EncoderId, context: &str) -> Result<(), GpuError> {
        let Some(rec) = self.encoders.get(&encoder.0) else {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                context,
                format!("encoder {} is stale, submitted, or cancelled", encoder.0),
            ));
        };
        if rec.epoch != self.epoch {
            return Err(GpuError::with_context(
                GpuErrorKind::DeviceLost,
                context,
                "encoder belongs to a lost device epoch",
            ));
        }
        Ok(())
    }

    fn validate_live_handle(
        &self,
        handle: DeviceBufferHandle,
        context: &str,
    ) -> Result<&BufferDesc, GpuError> {
        if handle.epoch != self.epoch {
            return Err(GpuError::with_context(
                GpuErrorKind::DeviceLost,
                context,
                format!(
                    "buffer handle ({}, gen {}) belongs to abandoned epoch {}",
                    handle.id, handle.generation, handle.epoch.0
                ),
            ));
        }
        self.ensure_device_alive(context)?;
        let Some(slot) = self.slots.get(handle.id as usize) else {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                context,
                format!("buffer slot {} does not exist", handle.id),
            ));
        };
        let Some(buf) = &slot.live else {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                context,
                format!(
                    "buffer slot {} (gen {}) has already been freed",
                    handle.id, handle.generation
                ),
            ));
        };
        if buf.generation != handle.generation {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                context,
                format!(
                    "stale buffer handle: slot {} expected gen {}, got gen {}",
                    handle.id, buf.generation, handle.generation
                ),
            ));
        }
        if !buf.caller_live {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                context,
                format!(
                    "buffer `{}` (slot {}, gen {}) was already released by caller",
                    buf.desc.label, handle.id, handle.generation
                ),
            ));
        }
        Ok(&buf.desc)
    }

    fn validate_map(&self, map: HostMapHandle, context: &str) -> Result<&HostMapRecord, GpuError> {
        if map.buffer.epoch != self.epoch {
            return Err(GpuError::with_context(
                GpuErrorKind::DeviceLost,
                context,
                "host map belongs to a lost device epoch",
            ));
        }
        let Some(rec) = self.host_maps.get(&map.id) else {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                context,
                format!("host map {} is stale or unmapped", map.id),
            ));
        };
        if rec.released_on_loss {
            return Err(GpuError::with_context(
                GpuErrorKind::DeviceLost,
                context,
                "host map invalidated by device loss",
            ));
        }
        if rec.handle != map {
            return Err(GpuError::with_context(
                GpuErrorKind::StaleHandle,
                context,
                "host map handle mismatch",
            ));
        }
        Ok(rec)
    }

    fn check_host_map_conflict(
        &self,
        buffer: DeviceBufferHandle,
        span: SubresourceSpan,
        gpu_access: GpuAccessMode,
        context: &str,
    ) -> Result<(), GpuError> {
        for map in self.host_maps.values() {
            if map.handle.buffer.id == buffer.id
                && span.overlaps(SubresourceSpan::Bytes(map.handle.span))
                && (gpu_access == GpuAccessMode::ReadWrite
                    || map.handle.access == HostMapAccess::Write)
            {
                return Err(GpuError::with_context(
                    GpuErrorKind::HostMapConflict,
                    context,
                    format!(
                        "GPU {:?} overlaps active {:?} host map {} on buffer slot {}",
                        gpu_access, map.handle.access, map.handle.id, buffer.id
                    ),
                ));
            }
        }
        Ok(())
    }

    fn remove_consumer(&mut self, buf_id: u32, key: ConsumerKey) {
        if let Some(buf) = self.slots.get_mut(buf_id as usize).and_then(|s| s.live.as_mut()) {
            buf.consumers.remove(&key);
        }
    }

    fn try_free_slot(&mut self, buf_id: u32) -> Option<DeviceBufferHandle> {
        let slot = self.slots.get_mut(buf_id as usize)?;
        let should_free = slot
            .live
            .as_ref()
            .is_some_and(|b| !b.caller_live && b.consumers.is_empty());
        if !should_free {
            return None;
        }
        let buf = slot.live.take().expect("checked live");
        self.live_bytes = self.live_bytes.saturating_sub(buf.desc.byte_size);
        self.total_frees += 1;
        if !slot.retired {
            self.free_slots.push(buf_id);
        }
        Some(DeviceBufferHandle {
            id: buf_id,
            generation: buf.generation,
            epoch: buf.epoch,
        })
    }

    fn record_abandoned_fence(&mut self, queue: QueueId, value: u64) {
        let watermark = self.abandoned_watermarks.get(&queue).copied().unwrap_or(0);
        if value <= watermark {
            return;
        }
        let intervals = self.abandoned_fences.entry(queue).or_default();
        let pos = intervals.partition_point(|&(start, _)| start <= value);
        let mut new_start = value;
        let mut new_end = value;
        let mut remove_start = pos;
        let mut remove_end = pos;
        if pos > 0 {
            let (ps, pe) = intervals[pos - 1];
            if value <= pe {
                return;
            }
            if value == pe.saturating_add(1) {
                new_start = ps;
                remove_start = pos - 1;
            }
        }
        if pos < intervals.len() {
            let (ns, ne) = intervals[pos];
            if value.saturating_add(1) == ns {
                new_end = ne;
                remove_end = pos + 1;
            }
        }
        intervals.splice(remove_start..remove_end, [(new_start, new_end)]);
        self.compact_abandoned_fences(queue);
    }

    fn compact_abandoned_fences(&mut self, queue: QueueId) {
        let completed = self.completed_fence(queue);
        let Some(intervals) = self.abandoned_fences.get_mut(&queue) else {
            return;
        };
        while intervals.len() > MAX_ABANDONED_INTERVALS {
            let Some(&(first_start, first_end)) = intervals.first() else {
                break;
            };
            if first_end > completed {
                break;
            }
            let _ = (first_start, intervals.remove(0));
            let wm = self.abandoned_watermarks.entry(queue).or_insert(0);
            *wm = (*wm).max(first_end);
        }
    }

    pub(crate) fn is_fence_abandoned_exact(&self, queue: QueueId, value: u64) -> bool {
        let Some(intervals) = self.abandoned_fences.get(&queue) else {
            return false;
        };
        let pos = intervals.partition_point(|&(start, _)| start <= value);
        pos > 0 && value <= intervals[pos - 1].1
    }

    fn is_fence_abandoned(&self, queue: QueueId, value: u64) -> bool {
        let wm = self.abandoned_watermarks.get(&queue).copied().unwrap_or(0);
        value <= wm || self.is_fence_abandoned_exact(queue, value)
    }

    fn record_completed_submission(&mut self, handle: SubmissionHandle) {
        if self.recent_completed_submissions.len() >= MAX_RECENT_COMPLETED {
            self.recent_completed_submissions.pop_front();
        }
        self.recent_completed_submissions.push_back(handle);
    }

    fn check_readback_write_conflict(
        &self,
        buffer: DeviceBufferHandle,
        span: SubresourceSpan,
        access: GpuAccessMode,
        context: &str,
    ) -> Result<(), GpuError> {
        if access != GpuAccessMode::ReadWrite {
            return Ok(());
        }
        for (&rb_id, rb) in &self.readbacks {
            if rb.buffer.id == buffer.id && span.overlaps(SubresourceSpan::Bytes(rb.span)) {
                return Err(GpuError::with_context(
                    GpuErrorKind::InFlightHazard,
                    context,
                    format!(
                        "GPU write overlaps unconsumed readback {rb_id} on buffer slot {}",
                        buffer.id
                    ),
                ));
            }
        }
        Ok(())
    }
}

fn subtract_byte_span(a: ByteSpan, b: ByteSpan) -> Vec<ByteSpan> {
    if !a.overlaps(b) {
        return vec![a];
    }
    if b.contains(a) {
        return Vec::new();
    }
    let (Some(ae), Some(be)) = (a.end(), b.end()) else {
        return vec![a];
    };
    let mut out = Vec::with_capacity(2);
    if b.offset > a.offset {
        out.push(ByteSpan::new(a.offset, b.offset - a.offset));
    }
    if be < ae {
        out.push(ByteSpan::new(be, ae - be));
    }
    out
}

fn to_resource_target(buffer_id: u32, span: SubresourceSpan) -> crate::exclusivity::GpuResourceTarget {
    use crate::exclusivity::GpuResourceTarget;
    match span {
        SubresourceSpan::Whole => GpuResourceTarget::Buffer { buffer_id },
        SubresourceSpan::Column { column_index, .. } => GpuResourceTarget::Column {
            buffer_id,
            column_index,
        },
        SubresourceSpan::Bytes(r) => GpuResourceTarget::ByteRange {
            buffer_id,
            offset: r.offset,
            len: r.len,
        },
    }
}

fn matches_target(
    target: crate::exclusivity::GpuResourceTarget,
    buffer_id: u32,
    span: SubresourceSpan,
) -> bool {
    target.overlaps(to_resource_target(buffer_id, span))
}
