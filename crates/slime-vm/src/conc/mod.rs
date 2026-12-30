//! Tasks, channels, locks, atomics and reactor waits.

mod intrinsics;
pub mod parked;
pub(crate) mod scheduler;
mod tasks;
