//! Dispatch-level GPU buffer exclusivity, pipeline barrier planner, and dirty-column masks.
//!
//! Tracks `@storage(read)` vs `@storage(read_write)` bindings across dispatches so
//! `slime-check` and `slime-lower` can enforce the Law of Exclusivity on `gpu_columns<T>`
//! and `gpu_buf<T>`:
//! - Two disjoint SoA columns of the same buffer may be bound simultaneously.
//! - Aliasing the same column (or whole buffer) within one dispatch when either binding
//!   is `ReadWrite` fails with `E_GPU_BINDING_ALIAS`.
//! - Consecutive dispatches emit exact RAW, WAR, and WAW resource barriers.
//! - CPU-dirty and GPU-dirty column bitmasks identify the minimal upload/readback surface.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{GpuError, GpuErrorKind};
use crate::ir::{GpuAddressSpace, GpuFuncId, GpuModule};
use crate::layout::referenced_globals_from;

/// Access mode claimed by a dispatch binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuAccessMode {
    /// Read-only `@storage(read)` (or `@uniform`) binding.
    Read,
    /// Exclusive read-write `@storage(read_write)` binding.
    ReadWrite,
}

/// Logical buffer or single SoA column targeted by a GPU binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GpuResourceTarget {
    /// Entire buffer (`gpu_buf<T>` or whole `gpu_columns<T>` backing).
    Buffer {
        /// Logical buffer identifier.
        buffer_id: u32,
    },
    /// One disjoint SoA column inside `gpu_columns<T>`.
    Column {
        /// Logical buffer identifier.
        buffer_id: u32,
        /// Zero-based field/column index.
        column_index: u32,
    },
    /// Half-open byte span `[offset, offset + len)` within a buffer.
    ByteRange {
        /// Logical buffer identifier.
        buffer_id: u32,
        /// Start byte offset.
        offset: u64,
        /// Span length in bytes.
        len: u64,
    },
}

impl GpuResourceTarget {
    fn buffer_id(self) -> u32 {
        match self {
            Self::Buffer { buffer_id }
            | Self::Column { buffer_id, .. }
            | Self::ByteRange { buffer_id, .. } => buffer_id,
        }
    }

    /// True if `self` fully contains every byte represented by `inner`.
    pub fn covers(self, inner: Self) -> bool {
        if self.buffer_id() != inner.buffer_id() {
            return false;
        }
        match (self, inner) {
            (_, Self::ByteRange { len: 0, .. }) => true,
            (Self::Buffer { .. }, _) => true,
            (Self::Column { column_index: a, .. }, Self::Column { column_index: b, .. }) => a == b,
            (
                Self::ByteRange {
                    offset: ao,
                    len: al,
                    ..
                },
                Self::ByteRange {
                    offset: bo,
                    len: bl,
                    ..
                },
            ) => match (ao.checked_add(al), bo.checked_add(bl)) {
                (Some(ae), Some(be)) => bo >= ao && be <= ae,
                _ => false,
            },
            _ => false,
        }
    }

    fn subtract(self, covered: Self) -> Vec<Self> {
        if !self.overlaps(covered) {
            return vec![self];
        }
        if covered.covers(self) {
            return Vec::new();
        }
        if let (
            Self::ByteRange {
                buffer_id,
                offset: ao,
                len: al,
            },
            Self::ByteRange {
                offset: bo,
                len: bl,
                ..
            },
        ) = (self, covered)
        {
            if let (Some(ae), Some(be)) = (ao.checked_add(al), bo.checked_add(bl)) {
                let mut out = Vec::with_capacity(2);
                if bo > ao {
                    out.push(Self::ByteRange {
                        buffer_id,
                        offset: ao,
                        len: bo - ao,
                    });
                }
                if be < ae {
                    out.push(Self::ByteRange {
                        buffer_id,
                        offset: be,
                        len: ae - be,
                    });
                }
                return out;
            }
        }
        vec![self]
    }

    /// True if `self` and `other` can refer to any common byte of the same buffer.
    pub fn overlaps(self, other: Self) -> bool {
        if self.buffer_id() != other.buffer_id() {
            return false;
        }
        match (self, other) {
            (Self::ByteRange { len: 0, .. }, _) | (_, Self::ByteRange { len: 0, .. }) => false,
            (
                Self::ByteRange {
                    offset: ao,
                    len: al,
                    ..
                },
                Self::ByteRange {
                    offset: bo,
                    len: bl,
                    ..
                },
            ) => match (ao.checked_add(al), bo.checked_add(bl)) {
                (Some(ae), Some(be)) => ao < be && bo < ae,
                _ => true,
            },
            (Self::Buffer { .. }, _) | (_, Self::Buffer { .. }) => true,
            (
                Self::Column { column_index: a, .. },
                Self::Column { column_index: b, .. },
            ) => a == b,
            (Self::Column { .. }, Self::ByteRange { .. })
            | (Self::ByteRange { .. }, Self::Column { .. }) => true,
        }
    }
}

/// Single resource binding supplied to a compute or render dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GpuResourceBinding {
    /// Backing buffer or SoA column identity.
    pub resource: GpuResourceTarget,
    /// Shader `@group(n)`.
    pub group: u32,
    /// Shader `@binding(n)`.
    pub binding: u32,
    /// Requested access mode.
    pub access: GpuAccessMode,
}

/// One dispatch step recorded in a command encoder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuDispatchSpec {
    /// Human-readable label (entry point or pass name).
    pub name: String,
    /// Bindings active during this dispatch.
    pub bindings: Vec<GpuResourceBinding>,
}

/// Synchronization hazard between consecutive dispatches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuHazardKind {
    /// Previous dispatch wrote this resource; current dispatch reads it.
    ReadAfterWrite,
    /// Previous dispatch read this resource; current dispatch writes it.
    WriteAfterRead,
    /// Previous dispatch wrote this resource; current dispatch writes it again.
    WriteAfterWrite,
}

/// Barrier requirement for a specific resource before a dispatch executes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GpuResourceHazard {
    /// Conflicting resource from an earlier dispatch in the current encoder.
    pub resource: GpuResourceTarget,
    /// Kind of ordering barrier required.
    pub kind: GpuHazardKind,
}

/// Planned barrier list emitted for a validated dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuDispatchPlan {
    /// Label of the dispatch this plan protects.
    pub dispatch_name: String,
    /// Exact ordering hazards that must be flushed before this dispatch starts.
    pub hazards: Vec<GpuResourceHazard>,
}

/// Dirty column state for a single logical buffer (`buffer_id`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirtyMask {
    /// Bit `i` indicates column `i` (`0..64`) is dirty.
    pub columns: u64,
    /// True when the whole buffer or a column with index `>= 64` is dirty.
    pub whole: bool,
}

impl DirtyMask {
    fn mark(&mut self, resource: GpuResourceTarget) {
        match resource {
            GpuResourceTarget::Buffer { .. } => self.whole = true,
            GpuResourceTarget::Column { column_index, .. } if column_index < 64 => {
                self.columns |= 1u64 << column_index;
            }
            GpuResourceTarget::Column { .. } => self.whole = true,
            GpuResourceTarget::ByteRange { len: 0, .. } => {}
            GpuResourceTarget::ByteRange { .. } => self.whole = true,
        }
    }

    /// True when neither any column bit nor `whole` is set.
    pub fn is_clean(self) -> bool {
        self.columns == 0 && !self.whole
    }
}

/// Tracks GPU buffer exclusivity, cross-dispatch barriers, and CPU/GPU dirty masks.
#[derive(Clone, Debug, Default)]
pub struct GpuBindingExclusivity {
    written_since_barrier: BTreeSet<GpuResourceTarget>,
    read_since_barrier: BTreeSet<GpuResourceTarget>,
    cpu_dirty: BTreeMap<u32, DirtyMask>,
    gpu_dirty: BTreeMap<u32, DirtyMask>,
}

impl GpuBindingExclusivity {
    /// Create a fresh exclusivity and barrier planner.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a CPU mutation on `resource` so the next upload mask includes it.
    pub fn mark_cpu_dirty(&mut self, resource: GpuResourceTarget) {
        self.cpu_dirty.entry(resource.buffer_id()).or_default().mark(resource);
    }

    /// Return and clear the pending CPU→GPU upload mask for `buffer_id`.
    pub fn take_upload_mask(&mut self, buffer_id: u32) -> DirtyMask {
        self.cpu_dirty.remove(&buffer_id).unwrap_or_default()
    }

    /// Inspect columns written by GPU dispatches that have not yet been acknowledged.
    pub fn gpu_dirty_mask(&self, buffer_id: u32) -> DirtyMask {
        self.gpu_dirty.get(&buffer_id).copied().unwrap_or_default()
    }

    /// Clear GPU-dirty tracking for `buffer_id` (e.g. after readback or full overwrite).
    pub fn clear_gpu_dirty(&mut self, buffer_id: u32) {
        self.gpu_dirty.remove(&buffer_id);
    }

    /// Clear per-encoder hazard state at the end of a submitted command buffer.
    pub fn reset_encoder(&mut self) {
        self.written_since_barrier.clear();
        self.read_since_barrier.clear();
    }

    /// Merge hazard and dirty-mask state from a sibling control-flow branch.
    pub fn merge_from(&mut self, other: &Self) {
        self.written_since_barrier
            .extend(other.written_since_barrier.iter().copied());
        self.read_since_barrier
            .extend(other.read_since_barrier.iter().copied());
        for (&id, &mask) in &other.cpu_dirty {
            let entry = self.cpu_dirty.entry(id).or_default();
            entry.columns |= mask.columns;
            entry.whole |= mask.whole;
        }
        for (&id, &mask) in &other.gpu_dirty {
            let entry = self.gpu_dirty.entry(id).or_default();
            entry.columns |= mask.columns;
            entry.whole |= mask.whole;
        }
    }

    /// Validate exclusivity within `spec`, compute required barriers against prior
    /// dispatches in the encoder, and update dirty masks.
    ///
    /// Rejects overlapping mutable bindings with `E_GPU_BINDING_ALIAS`.
    pub fn record_dispatch(&mut self, spec: &GpuDispatchSpec) -> Result<GpuDispatchPlan, GpuError> {
        for i in 0..spec.bindings.len() {
            for j in (i + 1)..spec.bindings.len() {
                let a = spec.bindings[i];
                let b = spec.bindings[j];
                if !a.resource.overlaps(b.resource) {
                    continue;
                }
                if a.access == GpuAccessMode::ReadWrite || b.access == GpuAccessMode::ReadWrite {
                    return Err(GpuError::with_context(
                        GpuErrorKind::BindingAlias,
                        &spec.name,
                        format!(
                            "binding @group({}) @binding({}) aliases mutable resource with @group({}) @binding({})",
                            a.group, a.binding, b.group, b.binding
                        ),
                    ));
                }
            }
        }

        let mut hazards = Vec::new();
        for b in &spec.bindings {
            match b.access {
                GpuAccessMode::Read => {
                    if self.written_since_barrier.iter().any(|w| w.overlaps(b.resource)) {
                        hazards.push(GpuResourceHazard {
                            resource: b.resource,
                            kind: GpuHazardKind::ReadAfterWrite,
                        });
                    }
                }
                GpuAccessMode::ReadWrite => {
                    if self.written_since_barrier.iter().any(|w| w.overlaps(b.resource)) {
                        hazards.push(GpuResourceHazard {
                            resource: b.resource,
                            kind: GpuHazardKind::WriteAfterWrite,
                        });
                    } else if self.read_since_barrier.iter().any(|r| r.overlaps(b.resource)) {
                        hazards.push(GpuResourceHazard {
                            resource: b.resource,
                            kind: GpuHazardKind::WriteAfterRead,
                        });
                    }
                }
            }
        }

        // Only settle the exact bytes/resources covered by each barrier so partial
        // barriers never erase unbarriered hazards on sibling columns or byte spans.
        for hazard in &hazards {
            let next_written: BTreeSet<_> = std::mem::take(&mut self.written_since_barrier)
                .into_iter()
                .flat_map(|w| w.subtract(hazard.resource))
                .collect();
            self.written_since_barrier = next_written;
            let next_read: BTreeSet<_> = std::mem::take(&mut self.read_since_barrier)
                .into_iter()
                .flat_map(|r| r.subtract(hazard.resource))
                .collect();
            self.read_since_barrier = next_read;
        }

        for b in &spec.bindings {
            match b.access {
                GpuAccessMode::Read => {
                    self.read_since_barrier.insert(b.resource);
                }
                GpuAccessMode::ReadWrite => {
                    self.written_since_barrier.insert(b.resource);
                    self.gpu_dirty.entry(b.resource.buffer_id()).or_default().mark(b.resource);
                }
            }
        }

        Ok(GpuDispatchPlan {
            dispatch_name: spec.name.clone(),
            hazards,
        })
    }
}

/// Check that dispatch binding access modes agree with the shader entry point's
/// `@uniform` / `@storage(read)` / `@storage(read_write)` declarations.
pub fn validate_entry_access(
    module: &GpuModule,
    entry_name: &str,
    bindings: &[GpuResourceBinding],
) -> Result<(), GpuError> {
    let Some(entry_idx) = module
        .functions
        .iter()
        .position(|f| f.stage.is_some() && f.name == entry_name)
    else {
        return Err(GpuError::with_context(
            GpuErrorKind::Validation,
            entry_name,
            "unknown shader entry point",
        ));
    };
    let used = referenced_globals_from(module, vec![GpuFuncId(entry_idx as u32)]);
    for b in bindings {
        let Some((_, global)) = module.globals.iter().enumerate().find(|(idx, g)| {
            used.contains(&crate::ir::GpuGlobalId(*idx as u32))
                && g.space != GpuAddressSpace::WorkGroup
                && g.group == b.group
                && g.binding == b.binding
        }) else {
            continue;
        };
        if global.space == GpuAddressSpace::StorageReadWrite && b.access != GpuAccessMode::ReadWrite
        {
            return Err(GpuError::with_context(
                GpuErrorKind::BindingAlias,
                entry_name,
                format!(
                    "@group({}) @binding({}) (`{}`) is `@storage(read_write)` in shader but bound read-only",
                    b.group, b.binding, global.name
                ),
            ));
        }
        if matches!(global.space, GpuAddressSpace::Uniform | GpuAddressSpace::StorageRead)
            && b.access == GpuAccessMode::ReadWrite
        {
            return Err(GpuError::with_context(
                GpuErrorKind::BindingAlias,
                entry_name,
                format!(
                    "@group({}) @binding({}) (`{}`) is read-only ({:?}) in shader but bound read-write",
                    b.group, b.binding, global.name, global.space
                ),
            ));
        }
    }
    Ok(())
}
