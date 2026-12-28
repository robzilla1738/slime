//! Deterministic MIR Reference Oracle interpreter for Slime.
#![allow(missing_docs)]

pub mod caps;
pub mod ffi;
pub mod gpu_oracle;
pub mod snapshot;
mod task_schedule;
pub use task_schedule::TaskSchedule;
pub mod trace;
pub mod value;
pub mod vm;

pub use caps::{normalize_cap_value, CapabilityProvider, NullCapabilities, ScriptedCapabilities};
pub use snapshot::{restore_world, snapshot_world, WorldSnapshot};
pub use trace::{BranchEdgeEvent, VecWriteTracer, WriteEvent, WriteTraceHook};
pub use value::{ColumnData, ColumnsInstance, HandleValue, RefStep, RefTarget, SlotEntry, TableInstance, Value};
pub use vm::{const_to_value, Vm, VmConfig, VmError, VmImage, VmImageCache, VmTrapDetail};
