//! Fast native Cranelift JIT backend and `<20 ms` live hot-swap engine for Slime.
//!
//! All `unsafe` code required to cast finalized `cranelift-jit` code pointers and
//! bridge raw pointers across the C ABI is strictly isolated in [`trampoline`];
//! every other module compiles under `#![deny(unsafe_code)]`.

#![deny(unsafe_code)]

mod callback;
mod edit;
pub mod layout;
pub mod lower;
pub mod runtime;
pub mod session;
pub mod trampoline;

pub use layout::{
    NATIVE_SLICE_ALIGN, NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF, NATIVE_SLICE_SIZE,
};
pub use session::{
    CraneliftError, HostArg, JitOptions, LiveSession, PinnedEpoch, PreparedCallback, SwapReport,
    VerifyMode,
};
