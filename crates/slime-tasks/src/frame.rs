//! Pin-free movable task frame descriptors, `(slot, offset)` projections, and `@on_cancel` hooks.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Opaque unique identifier for a task within a [`crate::TaskPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskId(pub u64);

/// Logical `@linear` resource slot owned by a task frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FrameSlot(pub u32);

/// Explicit pin-free projection `(slot, offset)` into a [`TaskFrame`] byte buffer.
///
/// Replaces raw self-referential pointers so suspended frames stay trivially movable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FrameRef {
    /// Logical frame slot index.
    pub slot: u32,
    /// Byte offset from the start of the frame buffer.
    pub offset: u32,
}

impl FrameRef {
    /// Construct a new `(slot, offset)` reference.
    pub const fn new(slot: u32, offset: u32) -> Self {
        Self { slot, offset }
    }
}

/// Scheduling priority lane for cooperative tasks (lower numeric value = higher priority).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TaskPriority {
    /// Latency-sensitive wake/control work.
    High = 0,
    /// Default priority for ordinary application tasks.
    #[default]
    Normal = 1,
    /// Background work guaranteed forward progress via anti-starvation fairness.
    Low = 2,
}

impl TaskPriority {
    /// Total number of priority lanes (`0..=2`).
    pub const COUNT: usize = 3;

    /// Lane index in `0..Self::COUNT`.
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Target memory ceiling per parked task (bytes), leaving room for 1M tasks in 1 GB.
pub const PARKED_FRAME_BUDGET_BYTES: usize = 1024;

/// Fixed header budget (bytes) shared across the task runtime contract.
pub const PARKED_FRAME_HEADER_BYTES: usize = 64;

/// Canonical wait reason tag encoded in a compact parked-task header.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParkedWaitKind {
    /// Task is runnable or idle (not waiting on any resource).
    None = 0,
    /// Parked receiving from a channel.
    ChanRecv = 1,
    /// Parked sending into a channel.
    ChanSend = 2,
    /// Parked acquiring a fair FIFO ticket lock.
    Lock = 3,
    /// Parked waiting for a monotonic virtual or host timer deadline.
    Timer = 4,
    /// Parked waiting for a non-blocking socket operation.
    Socket = 5,
    /// Parked inside `Net.wait` across listener, streams, channel, and deadline.
    NetWait = 6,
    /// Parked waiting for a structured `tasks(max: N)` admission slot.
    Slot = 7,
    /// Parked joining a structured task scope.
    Join = 8,
}

impl ParkedWaitKind {
    /// Total number of wait-kind discriminants (`0..=8`).
    pub const COUNT: usize = 9;
}

/// Callback invoked when a suspended task holding a `@linear` resource is cancelled.
pub type CancelFn = Box<dyn FnOnce(&mut TaskFrame) + Send>;

/// Recorded `@on_cancel` cleanup handler attached to a live `@linear` slot.
pub struct CancelEntry {
    /// Logical resource slot being guarded.
    pub resource_slot: u32,
    /// Static human-readable resource label.
    pub label: &'static str,
    /// Cleanup callback executed in reverse acquisition order on cancellation.
    pub handler: CancelFn,
}

impl fmt::Debug for CancelEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CancelEntry")
            .field("resource_slot", &self.resource_slot)
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

/// Event describing a single `@on_cancel` invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CancelEvent {
    /// Cancelled task identifier.
    pub task_id: TaskId,
    /// Resource slot cleaned up.
    pub resource_slot: u32,
    /// Resource label.
    pub label: &'static str,
    /// Reverse-order sequence number assigned by the runtime.
    pub seq: u64,
}

/// Optional event stream emitted to T14 `.slimerun` recorders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeEvent {
    /// A child task was spawned.
    TaskSpawn {
        /// Spawned task ID.
        task_id: TaskId,
    },
    /// A task trapped with an error.
    TaskTrap {
        /// Trapping task ID.
        task_id: TaskId,
        /// Trap message.
        message: String,
    },
    /// An `@on_cancel` handler executed during cancellation unwind.
    Cancel(CancelEvent),
    /// A bounded channel send succeeded.
    ChanSend {
        /// Resource ID.
        sync_id: u64,
        /// Sending task ID.
        task_id: TaskId,
        /// Monotonic channel ticket sequence.
        seq: u64,
    },
    /// A bounded channel receive succeeded.
    ChanRecv {
        /// Resource ID.
        sync_id: u64,
        /// Receiving task ID.
        task_id: TaskId,
        /// Monotonic channel ticket sequence.
        seq: u64,
    },
    /// A bounded channel was closed.
    ChanClose {
        /// Resource ID.
        sync_id: u64,
        /// Closing task ID.
        task_id: Option<TaskId>,
        /// Monotonic channel ticket sequence.
        seq: u64,
    },
    /// A task acquired a fair ticket lock.
    LockAcquire {
        /// Resource ID.
        sync_id: u64,
        /// Acquiring task ID.
        task_id: TaskId,
        /// Ticket number granted.
        ticket: u64,
    },
    /// A task released a fair ticket lock.
    LockRelease {
        /// Resource ID.
        sync_id: u64,
        /// Releasing task ID.
        task_id: TaskId,
        /// Ticket number released.
        ticket: u64,
    },
}

/// Shared optional hook called whenever runtime events occur.
pub type EventHook = Arc<dyn Fn(RuntimeEvent) + Send + Sync>;

/// Trap payload returned by a failing child task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskTrap {
    /// Task that trapped.
    pub task_id: TaskId,
    /// Human-readable trap reason.
    pub message: String,
}

/// Runtime errors produced by frames, synchronization primitives, or scopes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskError {
    /// `(slot, offset)` projection exceeded the frame buffer bounds.
    FrameBounds {
        /// Requested byte offset.
        offset: usize,
        /// Requested byte length.
        len: usize,
        /// Actual buffer capacity.
        cap: usize,
    },
    /// Channel was closed before the operation completed.
    ChannelClosed,
    /// Task was cancelled (cooperatively or by a sibling trap).
    Cancelled,
    /// Deadline expired before the task or scope completed.
    TimedOut,
    /// Task trapped.
    Trapped(TaskTrap),
    /// Wait-for graph cycle detected.
    Deadlock(crate::sync::DeadlockReport),
    /// Caller attempted to unlock a lock it does not own.
    NotLockOwner {
        /// Task attempting the release.
        task_id: TaskId,
        /// Current owner, if any.
        owner: Option<TaskId>,
    },
    /// Lock was released in a poisoned state by a faulting task.
    LockPoisoned(crate::containment::LockPoisonInfo),
    /// Invalid configuration (e.g. zero channel capacity).
    InvalidConfig(&'static str),
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FrameBounds { offset, len, cap } => {
                write!(f, "frame projection out of bounds: {offset}..{} (cap {cap})", offset + len)
            }
            Self::ChannelClosed => write!(f, "channel closed"),
            Self::Cancelled => write!(f, "task cancelled"),
            Self::TimedOut => write!(f, "task timed out"),
            Self::Trapped(t) => write!(f, "task {} trapped: {}", t.task_id.0, t.message),
            Self::Deadlock(report) => write!(f, "{}", report.summary),
            Self::NotLockOwner { task_id, owner } => {
                write!(f, "task {} does not own lock (owner: {owner:?})", task_id.0)
            }
            Self::LockPoisoned(info) => write!(f, "{info}"),
            Self::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
        }
    }
}

impl std::error::Error for TaskError {}

/// Outcome of polling a single resumable state-machine step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskPoll {
    /// Task parked on an external resource (channel, lock) and will be woken later.
    Pending,
    /// Task voluntarily yielded and should be re-enqueued immediately.
    Yielded,
    /// Task completed normally.
    Completed,
    /// Task observed cancellation. The scheduler unwinds any still-armed handlers.
    Cancelled,
    /// Task trapped; sibling tasks in the same scope cancel cooperatively.
    Trapped(String),
}

struct FrameColdMeta {
    on_cancel: Vec<CancelEntry>,
    call_sites: Vec<String>,
}

/// Compact pin-free resumable task frame.
///
/// Cold metadata (`on_cancel`, `call_sites`) is boxed lazily so 100,000 parked tasks
/// with small payloads stay well under 200 MB RSS.
pub struct TaskFrame {
    /// Unique task identifier.
    pub id: TaskId,
    /// Current state-machine resume tag (`0` = initial entry).
    pub state_tag: u32,
    /// Cooperative cancellation flag set by sibling trap or `cancel_all`.
    pub cancelled: bool,
    /// True while a stackful cooperative fiber is suspended inside this frame
    /// and must be resumed even on cancellation so wait queues unwind cleanly.
    pub resumable: bool,
    /// Movable state-machine frame bytes (zero interior pointers).
    pub bytes: Box<[u8]>,
    /// Lazy cold metadata (0 heap bytes unless cancellation hooks or call sites are used).
    cold: Option<Box<FrameColdMeta>>,
}

impl fmt::Debug for TaskFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskFrame")
            .field("id", &self.id)
            .field("state_tag", &self.state_tag)
            .field("cancelled", &self.cancelled)
            .field("byte_len", &self.bytes.len())
            .field(
                "on_cancel_len",
                &self.cold.as_ref().map_or(0, |c| c.on_cancel.len()),
            )
            .finish()
    }
}

impl TaskFrame {
    /// Construct a new task frame sized to `frame_bytes` initialized to zero.
    pub fn new(id: TaskId, frame_bytes: usize) -> Self {
        let bytes = if frame_bytes == 0 {
            Box::from([])
        } else {
            vec![0u8; frame_bytes].into_boxed_slice()
        };
        Self {
            id,
            state_tag: 0,
            cancelled: false,
            resumable: false,
            bytes,
            cold: None,
        }
    }

    /// Construct a frame from an existing byte slice.
    pub fn from_bytes(id: TaskId, data: &[u8]) -> Self {
        Self {
            id,
            state_tag: 0,
            cancelled: false,
            resumable: false,
            bytes: data.to_vec().into_boxed_slice(),
            cold: None,
        }
    }

    /// Approximate heap bytes owned directly by this frame descriptor.
    pub fn approx_heap_bytes(&self) -> usize {
        let cold_bytes = self.cold.as_ref().map_or(0, |c| {
            std::mem::size_of::<FrameColdMeta>()
                + c.on_cancel.capacity() * std::mem::size_of::<CancelEntry>()
                + c.call_sites.capacity() * std::mem::size_of::<String>()
                + c.call_sites.iter().map(String::capacity).sum::<usize>()
        });
        self.bytes.len() + cold_bytes
    }

    /// Total bytes retained by this parked frame descriptor (`size_of::<Self>()` + heap).
    pub fn approx_total_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.approx_heap_bytes()
    }

    /// Attach a call-site chain label used in deadlock cycle reports.
    pub fn push_call_site(&mut self, site: impl Into<String>) {
        self.cold
            .get_or_insert_with(|| {
                Box::new(FrameColdMeta {
                    on_cancel: Vec::new(),
                    call_sites: Vec::new(),
                })
            })
            .call_sites
            .push(site.into());
    }

    /// Borrow any recorded call-site labels.
    pub fn call_sites(&self) -> &[String] {
        self.cold
            .as_deref()
            .map_or(&[], |c| c.call_sites.as_slice())
    }

    /// Register an `@on_cancel` handler for a live `@linear` resource slot.
    pub fn register_on_cancel(
        &mut self,
        resource_slot: u32,
        label: &'static str,
        handler: CancelFn,
    ) {
        self.cold
            .get_or_insert_with(|| {
                Box::new(FrameColdMeta {
                    on_cancel: Vec::new(),
                    call_sites: Vec::new(),
                })
            })
            .on_cancel
            .push(CancelEntry {
                resource_slot,
                label,
                handler,
            });
    }

    /// Remove a resource slot's `@on_cancel` handler after normal consumption/close.
    pub fn disarm_on_cancel(&mut self, resource_slot: u32) -> bool {
        let Some(cold) = self.cold.as_mut() else {
            return false;
        };
        if let Some(pos) = cold
            .on_cancel
            .iter()
            .rposition(|e| e.resource_slot == resource_slot)
        {
            let _ = cold.on_cancel.remove(pos);
            return true;
        }
        false
    }

    /// Drain and run all live `@on_cancel` handlers in reverse acquisition order.
    pub fn run_on_cancel(&mut self, hook: Option<&EventHook>, cancel_seq: &AtomicU64) -> usize {
        let Some(cold) = self.cold.as_mut() else {
            return 0;
        };
        let mut entries = std::mem::take(&mut cold.on_cancel);
        let count = entries.len();
        for entry in entries.drain(..).rev() {
            let seq = cancel_seq.fetch_add(1, Ordering::Relaxed).saturating_add(1);
            (entry.handler)(self);
            if let Some(h) = hook {
                h(RuntimeEvent::Cancel(CancelEvent {
                    task_id: self.id,
                    resource_slot: entry.resource_slot,
                    label: entry.label,
                    seq,
                }));
            }
        }
        count
    }

    /// Read a byte slice at a pin-free `(slot, offset)` projection.
    pub fn read_at(&self, fref: FrameRef, len: usize) -> Result<&[u8], TaskError> {
        let start = fref.offset as usize;
        let end = start.checked_add(len).ok_or(TaskError::FrameBounds {
            offset: start,
            len,
            cap: self.bytes.len(),
        })?;
        self.bytes.get(start..end).ok_or(TaskError::FrameBounds {
            offset: start,
            len,
            cap: self.bytes.len(),
        })
    }

    /// Write bytes at a pin-free `(slot, offset)` projection.
    pub fn write_at(&mut self, fref: FrameRef, src: &[u8]) -> Result<(), TaskError> {
        let start = fref.offset as usize;
        let end = start.checked_add(src.len()).ok_or(TaskError::FrameBounds {
            offset: start,
            len: src.len(),
            cap: self.bytes.len(),
        })?;
        let cap = self.bytes.len();
        let dst = self.bytes.get_mut(start..end).ok_or(TaskError::FrameBounds {
            offset: start,
            len: src.len(),
            cap,
        })?;
        dst.copy_from_slice(src);
        Ok(())
    }

    /// Read a little-endian `u32` at `fref`.
    pub fn read_u32(&self, fref: FrameRef) -> Result<u32, TaskError> {
        let b = self.read_at(fref, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Write a little-endian `u32` at `fref`.
    pub fn write_u32(&mut self, fref: FrameRef, v: u32) -> Result<(), TaskError> {
        self.write_at(fref, &v.to_le_bytes())
    }

    /// Read a little-endian `u64` at `fref`.
    pub fn read_u64(&self, fref: FrameRef) -> Result<u64, TaskError> {
        let b = self.read_at(fref, 8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// Write a little-endian `u64` at `fref`.
    pub fn write_u64(&mut self, fref: FrameRef, v: u64) -> Result<(), TaskError> {
        self.write_at(fref, &v.to_le_bytes())
    }

    /// Read a little-endian `f64` at `fref`.
    pub fn read_f64(&self, fref: FrameRef) -> Result<f64, TaskError> {
        Ok(f64::from_bits(self.read_u64(fref)?))
    }

    /// Write a little-endian `f64` at `fref`.
    pub fn write_f64(&mut self, fref: FrameRef, v: f64) -> Result<(), TaskError> {
        self.write_u64(fref, v.to_bits())
    }
}
