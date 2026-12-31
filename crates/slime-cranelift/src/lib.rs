//! Fast native Cranelift JIT backend and `<20 ms` live hot-swap engine for Slime.
//!
//! All `unsafe` code required to cast finalized `cranelift-jit` code pointers and
//! bridge raw pointers across the C ABI is strictly isolated in [`trampoline`];
//! every other module compiles under `#![deny(unsafe_code)]`.

#![deny(unsafe_code)]

mod cache;
mod callback;
mod calls;
mod conc;
pub mod containment;
mod edit;
mod gpu;
mod iter;
mod numeric;
mod ops;
mod patterns;
mod text;
pub mod layout;
pub mod limits;
#[cfg(unix)]
mod net_wait;
pub mod lower;
pub mod runtime;
pub mod session;
pub mod shadow;
pub mod simd;
mod tiered;
pub mod trampoline;
pub mod watchpoint;

pub use cache::{CodeCacheStats, ContentCodeCache};
pub use layout::{
    NATIVE_SLICE_ALIGN, NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF, NATIVE_SLICE_SIZE,
};
pub use session::{
    CraneliftError, HostArg, JitOptions, JitTrapDetail, LiveSession, ModuleSwapReport, PinnedEpoch,
    PreparedCallback, SwapReport, VerifyMode,
};
pub use shadow::{JitVerifyError, JitVerifyErrorKind, JIT_VERIFY_TRAP_CODE};
pub use slime_tasks::monotonic_now_ns;
pub use tiered::{TieredOptions, TieredSession, TieredStats};
pub use watchpoint::{
    CowCheckpoint, CowMemory, WatchHit, WatchTarget, WriteBarrierLog, WriteRecord, COW_PAGE_SIZE,
};
