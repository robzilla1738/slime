//! Calls, host capabilities, extern "C" ABI and shared/fat-pointer lowering.

pub(crate) mod ffi;
pub(crate) mod once_lock;
pub(crate) mod rt;
mod intrinsics;
mod statements;
mod terminator;
