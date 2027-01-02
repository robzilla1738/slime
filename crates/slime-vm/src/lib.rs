//! Deterministic MIR Reference Oracle interpreter for Slime.
#![allow(missing_docs)]

pub mod caps;
pub mod compute_graph;
pub mod compute_placement;
pub mod compute_graph_plan;
pub mod compute_recovery;
pub mod containment;
pub mod debugger;
pub mod embed;
mod calls;
mod conc;
pub mod ffi;
pub mod fork_gpu;
mod gpu;
pub mod gpu_oracle;
pub mod limits;
mod iter;
mod numeric;
mod ops;
mod patterns;
mod text;
pub mod snapshot;
mod task_schedule;
pub use task_schedule::TaskSchedule;
pub mod tiered_hook;
pub mod trace;
pub mod value;
pub mod vm;

pub use caps::{normalize_cap_value, CapabilityProvider, NullCapabilities, ScriptedCapabilities};
pub use conc::parked::{
    CompactTaskHeader, ParkedWaitKind, VmParkedBytesReport, PARKED_FRAME_BUDGET_BYTES,
};
pub use snapshot::{
    rebase_compact_frame_snapshot, restore_world, snapshot_world, validate_compact_frame_snapshot,
    VmCallStatus, VmChanSnapshot,
    VmCompactColdSnapshot, VmCompactFrameSnapshot, VmCompactRefSnapshot, VmExecSnapshot,
    VmFrameSnapshot, VmLockGuardSnapshot, VmLockSnapshot, VmNetWaitArgsSnapshot,
    VmPendingStartSnapshot, VmSchedScopeSnapshot, VmSchedulerSnapshot, VmSlotArgsSnapshot,
    VmSocketArgsSnapshot, VmTaskScopeSnapshot, VmTaskSnapshot, VmWaitOutcomeSnapshot,
    VmWaitPayloadSnapshot, VmWaitStateSnapshot, WorldSnapshot,
};
pub use trace::{BranchEdgeEvent, VecWriteTracer, WriteEvent, WriteTraceHook};
pub use value::{ColumnData, ColumnsInstance, HandleValue, RefStep, RefTarget, SlotEntry, TableInstance, Value};
pub use vm::{const_to_value, Vm, VmConfig, VmError, VmImage, VmImageCache, VmTrapDetail};
