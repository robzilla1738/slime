//! Calls, closures, fat pointers, shared handles and host FFI operations.

mod ffi;
mod intrinsics;
pub(crate) mod once_lock;
mod invoke;
mod shared;
mod statements;
