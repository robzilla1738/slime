//! Tasks, channels, locks, atomics and reactor waits.

mod handles;
mod intrinsics;
pub mod parked;
pub(crate) mod scheduler;
mod tasks;
