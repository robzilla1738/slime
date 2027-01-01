//! Strictly isolated `unsafe` boundary for Cranelift JIT execution.
//!
//! ALL `unsafe` code in `slime-cranelift` lives in this module. Every other
//! module in the crate compiles under `#![deny(unsafe_code)]`.
//!
//! # Trusted Boundary Audit Inventory (§11)
//!
//! | # | Entry point / item | Unsafe operation | Preconditions & alias invariants | Owner | Teardown path | Covering tests |
//! |---|---|---|---|---|---|---|
//! | 1 | `JitFn` (`type` alias) | Foreign C-ABI call target | Compiled strictly by `lower::compile_function` with `(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`. | `session.rs` | Freed via `PinnedCodeGen` drop once last `Arc<CodeEpoch>` drains. | All `tests/differential.rs` + `tests/dsp_and_live_audit.rs` |
//! | 2 | `PinnedCodeGen` (`Sync` impl) | Cross-thread sharing of finalized `JITModule` | `finalize_definitions()` completed before wrapping; `_module` is never mutated or read via `&self`; only immutable RX pages execute. | `CodeEpoch` (`Arc`) | `Drop` runs on the single thread dropping the final `Arc`. | `sec7_epoch_pinning_concurrent_hot_swap_and_failed_swap` |
//! | 3 | `ScopedCapsSlot::{with_caps, call_provider}` | Lifetime erasure of `&mut dyn CapabilityProvider` | `Guard::drop` restores `prev` unconditionally on return or unwind before caller borrow ends; exclusive `&mut` yielded only inside `call_provider`. | `LiveSession::call*` | `Guard::drop` resets `ptr`. | `diff_globals_alloc_caps_and_assert` |
//! | 4 | `call_dispatch` | `DispatchTable` slot load + `transmute::<usize, JitFn>` + call | `ctx_ptr` comes from `with_scoped_host`; `func_id < dispatch_len`; slot holds a finalized `JitFn` pointer owned by the active `CodeEpoch`. No `&mut JitHostState` held across call. | `runtime.rs` / `session.rs` | Callee unwinds via `u32` trap code (no foreign panic across ABI). | `dispatch_and_slice_guards_reject_invalid_inputs`, all differential tests |
//! | 5 | `read_trap_span` / `with_host_mut` | Raw pointer field read / scoped `&mut JitHostState` | `ctx_ptr` valid within `with_scoped_host`; `with_host_mut` never re-enters JIT code while `&mut` is live. | `runtime.rs` | Borrow ends at closure exit. | `diff_callback_trap_preserves_inner_span_and_depth_span` |
//! | 6 | `with_bytes` / `with_bytes_mut` / `with_u64_slice` / `with_u32_slice` | `slice::from_raw_parts{,_mut}` | Non-null, aligned (for `u32`/`u64`), `bytes <= isize::MAX`; scoped closure prevents `'static` escape. | `runtime.rs` | Borrow ends at closure exit. | `dispatch_and_slice_guards_reject_invalid_inputs`, `diff_globals_alloc_caps_and_assert` |
//! | 7 | `AlignedBuf::{as_bytes, as_bytes_mut, verify_canary}` | `Box<[u64]>` reinterpreted as `[u8]` with optional 16 B leading/trailing guard canaries | `words` holds `(data_off + byte_len + trailing).max(1).div_ceil(8) * 8` bytes with 8-byte alignment (`data_off` is `0` or `16`); exclusive `&mut self` for mutable view. | `runtime.rs` / `session.rs` | `Box<[u64]>` dropped when owning entry clears. | `diff_host_table_arg_nested_struct_and_aligned_alloc`, `ticket02_native_64bit_slice_abi_c11_and_vm_parity`, `jit_verify` |
//! | 8 | `tests::dispatch_and_slice_guards_reject_invalid_inputs` | `ptr::add(1)` within local `[u8; 16]` | Stays strictly inside 16-byte stack array to test unaligned rejection. | `trampoline::tests` | Stack frame exit. | `dispatch_and_slice_guards_reject_invalid_inputs` |
//! | 9 | `OwnedJitModule::drop` | Release Cranelift code and data | Unpublished builds have no external callers. Every published dispatch entry retains its owner for the duration of the call. | Session build or pinned bundle | Failed builds and last strong reference | `retired_code`, `sec7_epoch_pinning_concurrent_hot_swap_and_failed_swap` |
//! | 10 | `allocation_probe` (unit tests only) | Forward the global allocator to `System` | Identical layouts and pointers, nonallocating thread-local counter | Unit test binary | Deallocation forwarded to `System` | `warmed_callback_keeps_host_storage_across_edits` |
//! | 11 | `JitContext.edit_words` / `DispatchTable::{bind, edit_words}` | Raw pointer to immutable per-slot scalar literal words | `DispatchTable::edits` owns `Arc<Edit>` pinning `edit.words: Box<[u64]>` for the entire `CodeEpoch` lifetime; entries are never rebound after publication, and JIT code loads `edit_words[func_id]` only for functions compiled with `edit_words > 0`. | `CodeEpoch` (`Arc`) | Dropped with `DispatchTable` after last `Arc<CodeEpoch>` drains. | `live_inputs` |
//! | 12 | `call_dispatch` shadow call-boundary registration | Passes `args.as_ptr()` and `ret_buf.as_mut_ptr()` as `usize` into `ShadowVerifier` | Registered only for the duration of `func(ctx_ptr, args_ptr, ret_ptr)` and popped before returning; no `&mut JitHostState` held across JIT entry. | `trampoline.rs` | Popped unconditionally on return from `func`. | `jit_verify` |
//! | 13 | `read_trap_capture` / `JitContext.frame_stack_ptr` | Reads `host.frame_stack[0..depth]` via `slice::from_raw_parts` | `frame_stack_ptr` points to `host.frame_stack` with `frame_stack_len` initialized slots for the entire `with_scoped_host` call; no `&mut` borrow overlaps `read_trap_capture`. | `trampoline.rs` | `host.frame_stack` owned by `JitHostState`. | `trap_diagnostics` |
//! | 14 | `DynamicLib` (`dlopen`/`dlsym`/`dlclose`) | Loads OS shared libraries and resolves raw C function pointers for Cranelift JIT `extern "c"` calls | Valid null-terminated library/symbol paths; handle stays alive as long as any resolved pointer is invoked; caller supplies matching C ABI signature. | `trampoline.rs` | `Drop` calls `dlclose(handle)`. | `tests/t13_dlopen_ffi.rs` |
//! | 15 | `fiber::TaskFiber` | Heap-pinned `Box<TaskFiber>` with `mmap`/`mprotect`/`munmap` 8 MiB demand-paged stack with a guard page + `global_asm!` register swap (`aarch64`/`x86_64`); explicit `FiberHandle` on `JitHostState` (zero TLS) | Exclusively owned by one `TaskPool` entry at a time; never caches thread-locals across `yield_pending`; never holds mutex guards across swap; x86_64 enters with `rsp % 16 == 8`. | `conc.rs` (`run_tasks_on_pool`) | `Drop` calls `munmap`. | `chan_v007_wait_progress_and_non_scalar_payloads` |
//! | 16 | `build_extern_c_thunks` | Compiles C-ABI Cranelift thunks invoking `dlsym`'d pointers for `slime-vm` `ExternCRegistry` | Caller guarantees `addr` matches `ext`'s C ABI signature and keeps backing `DynamicLib` alive for the closure lifetime; `Arc<OwnedJitModule>` pins RX pages until last closure drops. | `trampoline.rs` | `OwnedJitModule::drop` frees RX pages. | `ticket23_c_interop` |
//! | 17 | `poll_descriptors` | POSIX poll | The slice is exclusively borrowed through the call. No pointer is retained. | `net_wait.rs` | Slice borrow ends on return | `ticket27_net_wait` |
//! | 18 | `call_osr_entry` | Transmute finalized OSR entry pointer to `JitFn` and invoke | `code_addr` comes strictly from a finalized `PinnedCodeGen` owned by the caller for the call duration and compiled via `lower::compile_body_with_osr`; shares `invoke_code_addr` checks with `call_dispatch`. | `tiered.rs` | Same `u32` trap-code return as `call_dispatch` | `b04_dev_engine` |
//! | 19 | `safe_max_stack_bytes` | Windows current-thread stack bounds | Both output words are initialized and live for the OS call. | Current thread only. | `c03_frame_entry` |
#![allow(unsafe_code)]

#[cfg(unix)]
pub(crate) fn poll_descriptors(fds: &mut [libc::pollfd], timeout_ms: i32) -> std::io::Result<()> {
    let count = libc::nfds_t::try_from(fds.len()).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    // SAFETY: fds is writable for exactly count entries until poll returns.
    if unsafe { libc::poll(fds.as_mut_ptr(), count, timeout_ms) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

use std::ptr::{self, NonNull};
use std::slice;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use cranelift_jit::JITModule;
use slime_mir::{FuncId, Span, TrapCode, TrapOperandKind};
use slime_vm::CapabilityProvider;

use crate::runtime::JitHostState;

/// Cranelift intentionally leaks executable mappings on ordinary module drop.
/// Own the module from creation, including on compilation or finalization errors.
pub(crate) struct OwnedJitModule(Option<JITModule>);

impl OwnedJitModule {
    pub(crate) fn new(builder: cranelift_jit::JITBuilder) -> Self {
        Self(Some(JITModule::new(builder)))
    }

    /// Used only during construction, before publishing the dispatch table.
    pub(crate) fn building(&mut self) -> &mut JITModule {
        self.0.as_mut().expect("module present until drop")
    }
}

impl Drop for OwnedJitModule {
    fn drop(&mut self) {
        if let Some(module) = self.0.take() {
            // SAFETY: No pointer from an unpublished build is callable outside
            // its builder. After publication, each dispatch slot retains its
            // bundle in CodeEpoch::modules. Dispatch borrows the epoch through
            // return (including nested callbacks), so the last owner cannot
            // drop while any of these functions or their data are in use.
            unsafe { module.free_memory() };
        }
    }
}

/// Reference-counted finalized Cranelift `JITModule` kept alive by every
/// [`crate::session::CodeEpoch`] that references any of its compiled functions.
///
/// No mutation occurs after `finalize_definitions()`, guaranteeing executable
/// pages remain valid until the last in-flight call drains and drops its `Arc`.
pub struct PinnedCodeGen {
    _module: OwnedJitModule,
    #[cfg(any(unix, windows))]
    _extern_libs: Vec<DynamicLib>,
    pub(crate) literals: Vec<(usize, std::sync::Arc<[u8]>)>,
    /// Monotonic generation ID in which this bundle was compiled.
    pub generation: u64,
}

impl PinnedCodeGen {
    /// Wraps an already-finalized `JITModule` for epoch-pinned shared execution.
    pub(crate) fn new(
        mut module: OwnedJitModule,
        generation: u64,
        literals: Vec<(cranelift_module::DataId, std::sync::Arc<[u8]>)>,
    ) -> Self {
        let literals = literals.into_iter().map(|(id, bytes)| {
            let (ptr, _) = module.building().get_finalized_data(id);
            (ptr as usize, bytes)
        }).collect();
        Self {
            literals,
            #[cfg(any(unix, windows))]
            _extern_libs: Vec::new(),
            _module: module,
            generation,
        }
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn with_extern_libs(mut self, libs: Vec<DynamicLib>) -> Self {
        self._extern_libs = libs;
        self
    }
}

// SAFETY: After `JITModule::finalize_definitions()`, `_module` is never mutated
// or accessed through `&PinnedCodeGen`. Only its immutable RX code pages are
// invoked through `DispatchTable` pointers kept alive by the owning `CodeEpoch`.
// `JITModule` itself is `Send`, so dropping it on whichever thread releases the
// final `Arc<PinnedCodeGen>` is sound.
unsafe impl Sync for PinnedCodeGen {}

/// Byte offset of `dispatch_table` within [`JitContext`].
pub const CTX_DISPATCH_TABLE_OFF: i32 = 0;
/// Byte offset of `dispatch_len` within [`JitContext`].
pub const CTX_DISPATCH_LEN_OFF: i32 = 8;
/// Byte offset of `trap_span_file` within [`JitContext`].
pub const CTX_TRAP_SPAN_FILE_OFF: i32 = 16;
/// Byte offset of `trap_span_start` within [`JitContext`].
pub const CTX_TRAP_SPAN_START_OFF: i32 = 20;
/// Byte offset of `trap_span_end` within [`JitContext`].
pub const CTX_TRAP_SPAN_END_OFF: i32 = 24;
/// Byte offset of `trap_code` within [`JitContext`].
pub const CTX_TRAP_CODE_OFF: i32 = 28;
/// Byte offset of `call_depth` within [`JitContext`].
pub const CTX_CALL_DEPTH_OFF: i32 = 32;
/// Per-frame call-chain entry written by compiled Cranelift prologues and calls.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TrapFrameSlot {
    pub(crate) func_id: u32,
    pub(crate) call_file: u32,
    pub(crate) call_start: u32,
    pub(crate) call_end: u32,
}

/// Captured trap metadata read from [`JitContext`] after a non-zero return.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TrapCapture {
    pub(crate) span: Span,
    pub(crate) operand_kind: TrapOperandKind,
    pub(crate) val0: u64,
    pub(crate) val1: u64,
    pub(crate) stack: Vec<(FuncId, Span)>,
}

/// Byte offset of `max_call_depth` within [`JitContext`].
pub const CTX_MAX_CALL_DEPTH_OFF: i32 = 36;
/// Byte offset of `trap_operand_kind` within [`JitContext`].
pub const CTX_TRAP_OPERAND_KIND_OFF: i32 = std::mem::offset_of!(JitContext, trap_operand_kind) as i32;
/// Byte offset of `trap_val0` within [`JitContext`].
pub const CTX_TRAP_VAL0_OFF: i32 = std::mem::offset_of!(JitContext, trap_val0) as i32;
/// Byte offset of `trap_val1` within [`JitContext`].
pub const CTX_TRAP_VAL1_OFF: i32 = std::mem::offset_of!(JitContext, trap_val1) as i32;
/// Byte offset of `frame_stack_ptr` within [`JitContext`].
pub const CTX_FRAME_STACK_PTR_OFF: i32 = std::mem::offset_of!(JitContext, frame_stack_ptr) as i32;
/// Byte offset of `frame_stack_len` within [`JitContext`].
pub const CTX_FRAME_STACK_LEN_OFF: i32 = std::mem::offset_of!(JitContext, frame_stack_len) as i32;
/// Byte offset of `stack_bytes` within [`JitContext`].
pub const CTX_STACK_BYTES_OFF: i32 = std::mem::offset_of!(JitContext, stack_bytes) as i32;
/// Byte offset of `max_stack_bytes` within [`JitContext`].
pub const CTX_MAX_STACK_BYTES_OFF: i32 = std::mem::offset_of!(JitContext, max_stack_bytes) as i32;

/// Uniform compiled JIT entry-point signature.
///
/// Arguments:
/// - `ctx`: pointer to active [`JitContext`] for this invocation.
/// - `args`: pointer to packed `u64` argument slots (scalars inline, aggregates by pointer).
/// - `ret`: pointer to destination ABI buffer (may be null for `Unit` / ignored returns).
///
/// Returns `0` on success, or `TrapCode as u32` (`1..=17`) on trap.
pub type JitFn = unsafe extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32;

/// Fixed-layout execution header shared between Cranelift-generated x86-64 code
/// and Rust runtime helpers.
#[repr(C)]
pub struct JitContext {
    /// Pointer to the pinned [`DispatchTable`] atomic code-pointer array.
    pub dispatch_table: *const AtomicUsize,
    /// Number of valid entries in `dispatch_table`.
    pub dispatch_len: u64,
    /// Source file ID recorded by the active trap site.
    pub trap_span_file: u32,
    /// Byte start recorded by the active trap site.
    pub trap_span_start: u32,
    /// Byte end recorded by the active trap site.
    pub trap_span_end: u32,
    /// Auxiliary trap code (mirrors the returned `u32` on trap).
    pub trap_code: u32,
    /// Current dynamic recursion depth.
    pub call_depth: u32,
    /// Maximum allowed recursion depth (matches `slime_vm::VmConfig::max_call_depth`).
    pub max_call_depth: u32,
    /// Scoped pointer to the active [`JitHostState`], non-null only inside [`with_scoped_host`].
    host_ptr: *mut JitHostState,
    /// Read-only scalar inputs retained alongside this epoch's dispatch slots.
    edit_words: *const usize,
    /// `TrapOperandKind` discriminant recorded at the active inline trap site.
    pub trap_operand_kind: u32,
    /// First raw operand word recorded at the active inline trap site.
    pub trap_val0: u64,
    /// Second raw operand word recorded at the active inline trap site.
    pub trap_val1: u64,
    /// Host-owned call-frame ring used to reconstruct exact call chains on trap.
    pub(crate) frame_stack_ptr: *mut TrapFrameSlot,
    /// Capacity (in slots) of `frame_stack_ptr`.
    pub frame_stack_len: u32,
    /// Cumulative local-slot stack bytes active on this call chain (`C03`).
    pub stack_bytes: u64,
    /// Maximum allowed cumulative stack bytes before trapping `OutOfMemory` (`C03`).
    pub max_stack_bytes: u64,
}

pub(crate) const CTX_EDIT_WORDS_OFF: i32 = std::mem::offset_of!(JitContext, edit_words) as i32;

/// Pinned indirect function dispatch table enabling atomic O(1) hot-swapping.
///
/// Because `slots` is a `Box<[AtomicUsize]>`, its backing heap pointer remains
/// stable across moves of `LiveSession` or `JitModule`.
pub struct DispatchTable {
    slots: Box<[AtomicUsize]>,
    edits: Box<[Option<std::sync::Arc<crate::edit::Edit>>]>,
    edit_words: Box<[usize]>,
}

impl DispatchTable {
    /// Allocates a zero-initialized dispatch table with `count` slots.
    pub fn new(count: usize) -> Self {
        let mut v = Vec::with_capacity(count);
        for _ in 0..count {
            v.push(AtomicUsize::new(0));
        }
        Self {
            slots: v.into_boxed_slice(),
            edits: vec![None; count].into_boxed_slice(),
            edit_words: vec![0; count].into_boxed_slice(),
        }
    }

    pub(crate) fn edit(&self, id: FuncId) -> Option<&std::sync::Arc<crate::edit::Edit>> {
        self.edits[id.index()].as_ref()
    }

    // No entry can be rebound after publication. The Arc pins both the
    // normalized function and its aligned data until the last reader exits.
    pub(crate) fn bind(&mut self, id: FuncId, edit: std::sync::Arc<crate::edit::Edit>) {
        self.edit_words[id.index()] = edit.words.as_ptr() as usize;
        self.edits[id.index()] = Some(edit);
    }

    /// Returns the number of function slots in the table.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Returns `true` if the table has no function slots.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Atomically installs a finalized JIT code pointer into `func_id`'s slot.
    ///
    /// Internal invariant: caller must ensure `code_ptr` is a finalized function
    /// matching [`JitFn`] and the owning `JITModule` remains alive while referenced.
    pub(crate) fn store(&self, func_id: FuncId, code_ptr: *const u8) {
        if let Some(slot) = self.slots.get(func_id.index()) {
            slot.store(code_ptr as usize, Ordering::Release);
        }
    }

    /// Atomically loads the raw code pointer address for `func_id`.
    pub fn load(&self, func_id: FuncId) -> usize {
        self.slots
            .get(func_id.index())
            .map(|s| s.load(Ordering::Acquire))
            .unwrap_or(0)
    }

    /// Stable base pointer suitable for embedding in [`JitContext`].
    pub(crate) fn as_ptr(&self) -> *const AtomicUsize {
        self.slots.as_ptr()
    }
}

/// Type-erased raw capability provider pointer serialized by `ScopedCapsSlot`'s mutex.
struct RawCapsPtr(NonNull<dyn CapabilityProvider + 'static>);

// SAFETY: Every dereference occurs strictly while holding `ScopedCapsSlot`'s mutex,
// and `Guard::drop` clears the pointer under the same mutex before the borrowed
// `&mut dyn CapabilityProvider` lifetime can end.
unsafe impl Send for RawCapsPtr {}

/// Type-erased scoped capability provider pointer shared with structured `tasks` workers.
/// Lazily allocates its backing mutex slot once on first `with_caps` so `default()` and
/// warm callback invocations allocate zero bytes.
#[derive(Default)]
pub struct ScopedCapsSlot {
    inner: Option<std::sync::Arc<std::sync::Mutex<Option<RawCapsPtr>>>>,
}

impl ScopedCapsSlot {
    /// Shares this active slot with child worker fibers for a structured task scope
    /// that strictly joins before `with_caps` returns.
    pub(crate) fn share(&self) -> Self {
        Self { inner: self.inner.as_ref().map(std::sync::Arc::clone) }
    }

    /// Runs `f` with `caps` installed for the dynamic extent of `f`.
    /// The slot is restored under the lock even if `f` unwinds.
    pub(crate) fn with_caps<R>(&mut self, caps: &mut dyn CapabilityProvider, f: impl FnOnce(&mut Self) -> R) -> R {
        struct Guard {
            inner: std::sync::Arc<std::sync::Mutex<Option<RawCapsPtr>>>,
            prev: Option<RawCapsPtr>,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                let mut slot = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                *slot = self.prev.take();
            }
        }
        let raw: *mut (dyn CapabilityProvider + '_) = caps;
        // SAFETY: We erase the lifetime solely while `Guard` is alive on this stack
        // frame; `Guard::drop` unconditionally restores `prev` under the mutex before
        // `caps` can end.
        let erased: *mut (dyn CapabilityProvider + 'static) =
            unsafe { std::mem::transmute::<*mut (dyn CapabilityProvider + '_), *mut (dyn CapabilityProvider + 'static)>(raw) };
        let Some(nn) = NonNull::new(erased) else {
            return f(self);
        };
        let arc = self
            .inner
            .get_or_insert_with(|| std::sync::Arc::new(std::sync::Mutex::new(None)));
        let prev = arc.lock().unwrap_or_else(|e| e.into_inner()).replace(RawCapsPtr(nn));
        let _guard = Guard {
            inner: std::sync::Arc::clone(arc),
            prev,
        };
        f(self)
    }

    /// Temporarily lends `&mut dyn CapabilityProvider` to `f` if a provider is active.
    pub(crate) fn call_provider<R>(&mut self, f: impl FnOnce(&mut dyn CapabilityProvider) -> R) -> Option<R> {
        let slot = self.inner.as_ref()?.lock().unwrap_or_else(|e| e.into_inner());
        let ptr = slot.as_ref()?.0;
        // SAFETY: `ptr` was installed by `with_caps` for a dynamic scope strictly
        // enclosing this call, and `slot`'s mutex guarantees exclusive `&mut` access.
        let caps = unsafe { &mut *ptr.as_ptr() };
        Some(f(caps))
    }
}

/// Compute conservative usable stack headroom for the current thread so large-frame
/// recursion traps with `TrapCode::OutOfMemory` before hitting the OS guard page,
/// even on 512 KiB / 2 MiB worker or test threads.
pub(crate) fn safe_max_stack_bytes() -> u64 {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    const GUARD_HEADROOM: usize = 256 * 1024;
    let cap = crate::limits::DEFAULT_MAX_STACK_BYTES;
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThreadStackLimits(low: *mut usize, high: *mut usize);
        }
        let (mut low, mut high) = (0usize, 0usize);
        // SAFETY: both pointers address distinct, writable ULONG_PTR values.
        unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
        let sp = ptr::addr_of!(low) as usize;
        if sp <= low || sp > high {
            return 0;
        }
        sp.saturating_sub(low).saturating_sub(GUARD_HEADROOM).min(cap as usize) as u64
    }
    #[cfg(target_os = "macos")]
    {
        let marker = 0u8;
        let sp = ptr::addr_of!(marker) as usize;
        // SAFETY: `pthread_self()` returns the calling thread handle; the `*_np`
        // stack queries read immutable thread-stack bounds.
        let (top, sz) = unsafe {
            let me = libc::pthread_self();
            (
                libc::pthread_get_stackaddr_np(me) as usize,
                libc::pthread_get_stacksize_np(me),
            )
        };
        let low = top.saturating_sub(sz);
        if sp > low && sp <= top {
            return sp
                .saturating_sub(low)
                .saturating_sub(GUARD_HEADROOM)
                .min(cap as usize) as u64;
        }
    }
    #[cfg(target_os = "linux")]
    {
        let marker = 0u8;
        let sp = ptr::addr_of!(marker) as usize;
        // SAFETY: Initializes, queries, and destroys a stack-local `pthread_attr_t`.
        let bounds = unsafe {
            let mut attr: libc::pthread_attr_t = std::mem::zeroed();
            if libc::pthread_attr_init(&mut attr) == 0 {
                let got = if libc::pthread_getattr_np(libc::pthread_self(), &mut attr) == 0 {
                    let mut addr: *mut libc::c_void = ptr::null_mut();
                    let mut sz: libc::size_t = 0;
                    (libc::pthread_attr_getstack(&attr, &mut addr, &mut sz) == 0)
                        .then_some((addr as usize, sz))
                } else {
                    None
                };
                libc::pthread_attr_destroy(&mut attr);
                got
            } else {
                None
            }
        };
        if let Some((low, sz)) = bounds {
            let top = low.saturating_add(sz);
            if sp > low && sp <= top {
                return sp
                    .saturating_sub(low)
                    .saturating_sub(GUARD_HEADROOM)
                    .min(cap as usize) as u64;
            }
        }
    }
    #[cfg(not(windows))]
    { cap }
}

// Windows commits reserved stack one guard page at a time. A legal large
// frame must touch every intervening page, including in native ABI thunks.
#[cfg(windows)]
pub(crate) fn enable_stack_probes(flags: &mut cranelift_codegen::settings::Builder) -> Result<(), String> {
    use cranelift_codegen::settings::Configurable;
    flags.set("enable_probestack", "true").map_err(|e| e.to_string())?;
    flags.set("probestack_strategy", "inline").map_err(|e| e.to_string())
}

/// Runs `f` with a stack-allocated [`JitContext`] bound to `dispatch` and `host`.
///
/// The returned value cannot reference the scoped `JitContext` pointer.
pub(crate) fn with_scoped_host<R>(
    dispatch: &DispatchTable,
    host: &mut JitHostState,
    max_call_depth: u32,
    f: impl FnOnce(*mut JitContext) -> R,
) -> R {
    let needed = max_call_depth as usize;
    if host.frame_stack.len() < needed {
        host.frame_stack.resize(needed, TrapFrameSlot::default());
    }
    let frame_stack_ptr = host.frame_stack.as_mut_ptr();
    let frame_stack_len = host.frame_stack.len() as u32;
    let host_ptr = ptr::from_mut(host);
    let mut ctx = JitContext {
        dispatch_table: dispatch.as_ptr(),
        dispatch_len: dispatch.len() as u64,
        trap_span_file: 0,
        trap_span_start: 0,
        trap_span_end: 0,
        trap_code: 0,
        call_depth: 0,
        max_call_depth,
        host_ptr,
        edit_words: dispatch.edit_words.as_ptr(),
        trap_operand_kind: 0,
        trap_val0: 0,
        trap_val1: 0,
        frame_stack_ptr,
        frame_stack_len,
        stack_bytes: 0,
        max_stack_bytes: safe_max_stack_bytes(),
    };
    f(ptr::from_mut(&mut ctx))
}

/// Snapshot of immutable epoch dispatch header words safe to pass to scoped worker threads
/// strictly joined before the enclosing host call returns.
#[derive(Clone, Copy)]
pub(crate) struct DispatchHeader {
    dispatch_table: usize,
    dispatch_len: u64,
    edit_words: usize,
    max_call_depth: u32,
}

pub(crate) fn snapshot_dispatch_header(ctx_ptr: *mut JitContext) -> Option<DispatchHeader> {
    if ctx_ptr.is_null() {
        return None;
    }
    // SAFETY: `ctx_ptr` is active inside `with_scoped_host`.
    unsafe {
        Some(DispatchHeader {
            dispatch_table: (*ctx_ptr).dispatch_table as usize,
            dispatch_len: (*ctx_ptr).dispatch_len,
            edit_words: (*ctx_ptr).edit_words as usize,
            max_call_depth: (*ctx_ptr).max_call_depth,
        })
    }
}

pub(crate) fn call_dispatch_with_child(
    hdr: DispatchHeader,
    host: &mut JitHostState,
    func_id: u32,
    args: &[u64],
    ret_buf: &mut [u8],
) -> u32 {
    let needed = hdr.max_call_depth as usize;
    if host.frame_stack.len() < needed {
        host.frame_stack.resize(needed, TrapFrameSlot::default());
    }
    let frame_stack_ptr = host.frame_stack.as_mut_ptr();
    let frame_stack_len = host.frame_stack.len() as u32;
    let host_ptr = ptr::from_mut(host);
    let mut ctx = JitContext {
        dispatch_table: hdr.dispatch_table as *const AtomicUsize,
        dispatch_len: hdr.dispatch_len,
        trap_span_file: 0,
        trap_span_start: 0,
        trap_span_end: 0,
        trap_code: 0,
        call_depth: 0,
        max_call_depth: hdr.max_call_depth,
        host_ptr,
        edit_words: hdr.edit_words as *const usize,
        trap_operand_kind: 0,
        trap_val0: 0,
        trap_val1: 0,
        frame_stack_ptr,
        frame_stack_len,
        stack_bytes: 0,
        max_stack_bytes: safe_max_stack_bytes(),
    };
    call_dispatch(ptr::from_mut(&mut ctx), func_id, args, ret_buf)
}

/// Invokes a compiled coroutine entry point using an existing caller `JitContext`.
pub(crate) fn call_coro_child(
    ctx_ptr: *mut JitContext,
    dispatch: &DispatchTable,
    slot_id: u32,
    func_id: u32,
    ret_buf: &mut [u8],
) -> u32 {
    if ctx_ptr.is_null() {
        return TrapCode::Panic as u32;
    }
    let code_addr = dispatch.load(FuncId(slot_id));
    if code_addr == 0 {
        return TrapCode::Panic as u32;
    }
    invoke_code_addr(ctx_ptr, func_id, code_addr, &[], ret_buf)
}

/// Invokes a root compiled coroutine entry point on a worker `JitHostState`.
pub(crate) fn call_coro_with_child(
    hdr: DispatchHeader,
    coro_dispatch: &DispatchTable,
    slot_id: u32,
    host: &mut JitHostState,
    func_id: u32,
    ret_buf: &mut [u8],
) -> u32 {
    let needed = hdr.max_call_depth as usize;
    if host.frame_stack.len() < needed {
        host.frame_stack.resize(needed, TrapFrameSlot::default());
    }
    let frame_stack_ptr = host.frame_stack.as_mut_ptr();
    let frame_stack_len = host.frame_stack.len() as u32;
    let host_ptr = ptr::from_mut(host);
    let mut ctx = JitContext {
        dispatch_table: hdr.dispatch_table as *const AtomicUsize,
        dispatch_len: hdr.dispatch_len,
        trap_span_file: 0,
        trap_span_start: 0,
        trap_span_end: 0,
        trap_code: 0,
        call_depth: 0,
        max_call_depth: hdr.max_call_depth,
        host_ptr,
        edit_words: hdr.edit_words as *const usize,
        trap_operand_kind: 0,
        trap_val0: 0,
        trap_val1: 0,
        frame_stack_ptr,
        frame_stack_len,
        stack_bytes: 0,
        max_stack_bytes: safe_max_stack_bytes(),
    };
    call_coro_child(ptr::from_mut(&mut ctx), coro_dispatch, slot_id, func_id, ret_buf)
}

/// Invokes the compiled function currently stored at `func_id` in `ctx`'s dispatch table.
///
/// Returns `0` on success, or `TrapCode as u32` on trap.
pub(crate) fn call_dispatch(
    ctx_ptr: *mut JitContext,
    func_id: u32,
    args: &[u64],
    ret_buf: &mut [u8],
) -> u32 {
    if ctx_ptr.is_null() {
        return TrapCode::Panic as u32;
    }
    // SAFETY: `ctx_ptr` is created by `with_scoped_host` and remains valid for the
    // duration of the host call. We read only the immutable dispatch header fields
    // and drop all references before invoking JIT code.
    let code_addr = unsafe {
        let table = (*ctx_ptr).dispatch_table;
        let len = (*ctx_ptr).dispatch_len;
        if table.is_null() || (func_id as u64) >= len {
            return TrapCode::Panic as u32;
        }
        (*table.add(func_id as usize)).load(Ordering::Acquire)
    };
    if code_addr == 0 {
        return TrapCode::Panic as u32;
    }
    invoke_code_addr(ctx_ptr, func_id, code_addr, args, ret_buf)
}

/// Invokes a finalized mid-loop OSR entry pointer compiled by `lower::compile_body_with_osr`.
pub(crate) fn call_osr_entry(
    ctx_ptr: *mut JitContext,
    func_id: u32,
    code_addr: usize,
    raw_locals: &[u64],
    ret_buf: &mut [u8],
) -> u32 {
    if ctx_ptr.is_null() || code_addr == 0 {
        return TrapCode::Panic as u32;
    }
    invoke_code_addr(ctx_ptr, func_id, code_addr, raw_locals, ret_buf)
}

/// Safely invokes a finalized `cranelift-jit` SIMD or `@lanes` kernel using
/// the unified calling convention (`args` holds pointers/counts as `u64`).
///
/// Validates non-null code pointer and runs with a fresh [`JitContext`] so
/// callers (including `#![deny(unsafe_code)]` tests) stay completely safe.
pub fn call_simd_kernel(
    jit: &cranelift_jit::JITModule,
    func_id: cranelift_module::FuncId,
    args: &[u64],
) -> u32 {
    let code_ptr = jit.get_finalized_function(func_id);
    if code_ptr.is_null() {
        return TrapCode::Panic as u32;
    }
    let mut ctx = JitContext {
        dispatch_table: ptr::null(),
        dispatch_len: 0,
        trap_span_file: 0,
        trap_span_start: 0,
        trap_span_end: 0,
        trap_code: 0,
        call_depth: 0,
        max_call_depth: crate::limits::DEFAULT_MAX_CALL_DEPTH,
        host_ptr: ptr::null_mut(),
        edit_words: ptr::null(),
        trap_operand_kind: 0,
        trap_val0: 0,
        trap_val1: 0,
        frame_stack_ptr: ptr::null_mut(),
        frame_stack_len: 0,
        stack_bytes: 0,
        max_stack_bytes: safe_max_stack_bytes(),
    };
    let mut ret_buf = [0u8; 8];
    invoke_code_addr(ptr::from_mut(&mut ctx), 0, code_ptr as usize, args, &mut ret_buf)
}

fn invoke_code_addr(
    ctx_ptr: *mut JitContext,
    func_id: u32,
    code_addr: usize,
    args: &[u64],
    ret_buf: &mut [u8],
) -> u32 {
    let args_ptr = if args.is_empty() {
        ptr::null()
    } else {
        args.as_ptr()
    };
    let ret_ptr = if ret_buf.is_empty() {
        ptr::null_mut()
    } else {
        ret_buf.as_mut_ptr()
    };
    let shadow_active = with_host_mut(ctx_ptr, |host| {
        if !host.shadow_enabled() {
            return false;
        }
        host.shadow.push_frame(
            FuncId(func_id),
            slime_mir::BlockId(0),
            Span::synthetic(),
        );
        if !args.is_empty() {
            host.shadow.register_stack_slot(
                args_ptr as usize,
                std::mem::size_of_val(args),
                false,
                true,
                crate::shadow::RegionKind::HostBuffer,
            );
        }
        if !ret_buf.is_empty() {
            host.shadow.register_stack_slot(
                ret_ptr as usize,
                ret_buf.len(),
                true,
                false,
                crate::shadow::RegionKind::HostBuffer,
            );
        }
        true
    })
    .unwrap_or(false);
    // SAFETY: `code_addr` was loaded from a `DispatchTable` populated strictly with
    // finalized `JITModule` function pointers matching `JitFn`. The owning `PinnedCodeGen`
    // outlives this call because callers pin an immutable `Arc<CodeEpoch>` across
    // dispatch, keeping all referenced code bundles alive even under concurrent or
    // re-entrant hot-swaps until the final epoch handle drops.
    let status = unsafe {
        let func: JitFn = std::mem::transmute::<usize, JitFn>(code_addr);
        func(ctx_ptr, args_ptr, ret_ptr)
    };
    if shadow_active {
        let verify_st = with_host_mut(ctx_ptr, |host| {
            let pop_st = host.shadow.pop_frame();
            let can_st = host.verify_all_canaries();
            if can_st != 0 {
                can_st
            } else {
                pop_st
            }
        })
        .unwrap_or(0);
        if status == 0 && verify_st != 0 {
            return verify_st;
        }
    }
    status
}

/// Reads trap span, operand values, and live call chain from `ctx_ptr`.
/// Must be called strictly inside `with_scoped_host`.
pub(crate) fn read_trap_capture(ctx_ptr: *mut JitContext) -> TrapCapture {
    if ctx_ptr.is_null() {
        return TrapCapture::default();
    }
    // SAFETY: `ctx_ptr` is valid inside `with_scoped_host`, and `frame_stack_ptr`
    // points into `host.frame_stack` which outlives the JIT invocation.
    let (span, kind, val0, val1, depth, stack_ptr, stack_len) = unsafe {
        let c = &*ctx_ptr;
        (
            Span::new(c.trap_span_file, c.trap_span_start, c.trap_span_end),
            TrapOperandKind::from_u32(c.trap_operand_kind).unwrap_or(TrapOperandKind::None),
            c.trap_val0,
            c.trap_val1,
            c.call_depth as usize,
            c.frame_stack_ptr,
            c.frame_stack_len as usize,
        )
    };
    let count = if stack_ptr.is_null() {
        0
    } else {
        depth.min(stack_len)
    };
    let mut stack = Vec::with_capacity(count);
    if count > 0 {
        // SAFETY: `stack_ptr` points to `stack_len >= count` initialized `TrapFrameSlot`s
        // inside `host.frame_stack`, and no mutable reference is active here.
        let slots = unsafe { slice::from_raw_parts(stack_ptr, count) };
        for i in (0..count).rev() {
            let call_span = if i + 1 < count {
                let frame = slots[i];
                if frame.call_file == u32::MAX {
                    Span::synthetic()
                } else {
                    Span::new(frame.call_file, frame.call_start, frame.call_end)
                }
            } else {
                span
            };
            stack.push((FuncId(slots[i].func_id), call_span));
        }
    }
    TrapCapture {
        span,
        operand_kind: kind,
        val0,
        val1,
        stack,
    }
}

/// Borrows `JitHostState` exclusively inside `f` without holding the borrow across
/// any re-entrant JIT invocation.
pub(crate) fn with_host_mut<R>(ctx_ptr: *mut JitContext, f: impl FnOnce(&mut JitHostState) -> R) -> Option<R> {
    if ctx_ptr.is_null() {
        return None;
    }
    // SAFETY: `host_ptr` is non-null only inside `with_scoped_host`. Callers must
    // not call back into JIT code inside `f`, ensuring exclusive access.
    let host_ptr = unsafe { (*ctx_ptr).host_ptr };
    if host_ptr.is_null() {
        return None;
    }
    let host = unsafe { &mut *host_ptr };
    Some(f(host))
}

/// Scoped immutable view over raw bytes crossing the C ABI.
pub(crate) fn with_bytes<R>(ptr: *const u8, len: usize, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    if len == 0 {
        return Some(f(&[]));
    }
    if ptr.is_null() || len > isize::MAX as usize {
        return None;
    }
    // SAFETY: Caller passes a valid pointer to at least `len` initialized bytes for
    // the duration of this runtime helper invocation.
    let bytes = unsafe { slice::from_raw_parts(ptr, len) };
    Some(f(bytes))
}

/// Scoped mutable view over raw bytes crossing the C ABI.
pub(crate) fn with_bytes_mut<R>(ptr: *mut u8, len: usize, f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
    if len == 0 {
        return Some(f(&mut []));
    }
    if ptr.is_null() || len > isize::MAX as usize {
        return None;
    }
    // SAFETY: Caller passes a valid, uniquely accessible pointer to at least `len`
    // bytes for the duration of this runtime helper invocation.
    let bytes = unsafe { slice::from_raw_parts_mut(ptr, len) };
    Some(f(bytes))
}

/// Scoped immutable view over `u64` slots crossing the C ABI.
pub(crate) fn with_u64_slice<R>(ptr: *const u64, len: usize, f: impl FnOnce(&[u64]) -> R) -> Option<R> {
    if len == 0 {
        return Some(f(&[]));
    }
    if ptr.is_null()
        || !ptr.is_aligned()
        || len.checked_mul(std::mem::size_of::<u64>()).is_none_or(|b| b > isize::MAX as usize)
    {
        return None;
    }
    // SAFETY: Caller passes an aligned pointer to `len` initialized `u64` entries
    // for the duration of this runtime helper invocation.
    let items = unsafe { slice::from_raw_parts(ptr, len) };
    Some(f(items))
}

/// Scoped immutable view over `u32` slots crossing the C ABI.
pub(crate) fn with_u32_slice<R>(ptr: *const u32, len: usize, f: impl FnOnce(&[u32]) -> R) -> Option<R> {
    if len == 0 {
        return Some(f(&[]));
    }
    if ptr.is_null()
        || !ptr.is_aligned()
        || len.checked_mul(std::mem::size_of::<u32>()).is_none_or(|b| b > isize::MAX as usize)
    {
        return None;
    }
    // SAFETY: Caller passes an aligned pointer to `len` initialized `u32` entries
    // for the duration of this runtime helper invocation.
    let items = unsafe { slice::from_raw_parts(ptr, len) };
    Some(f(items))
}

/// Heap buffer guaranteed to have at least 8-byte alignment for all Slime ABI types.
///
/// When `guard_id` is `Some`, allocates 16-byte leading and trailing guard canaries
/// around the logical prefix so trampoline overruns/underflows are caught deterministically.
pub struct AlignedBuf {
    words: Arc<Vec<u64>>,
    data_off: usize,
    byte_len: usize,
    guard_id: Option<u64>,
}

impl AlignedBuf {
    /// Fallible allocation with optional 16-byte leading/trailing guard canaries.
    pub(crate) fn try_new_zeroed_for(byte_len: usize, guard_id: Option<u64>) -> Option<Self> {
        let (data_off, trailing) = if guard_id.is_some() {
            (crate::shadow::GUARD_BYTES, crate::shadow::GUARD_BYTES)
        } else {
            (0, 0)
        };
        let total = data_off.checked_add(byte_len)?.checked_add(trailing)?;
        let n = total.max(1).div_ceil(std::mem::size_of::<u64>());
        let mut words = Vec::new();
        words.try_reserve_exact(n).ok()?;
        words.resize(n, 0);
        let mut buf = Self {
            words: Arc::new(words),
            data_off,
            byte_len,
            guard_id,
        };
        buf.init_canaries();
        Some(buf)
    }

    /// Allocates a zero-initialized 8-byte aligned buffer holding at least `byte_len` bytes.
    pub(crate) fn new_zeroed(byte_len: usize) -> Self {
        Self::new_zeroed_for(byte_len, None)
    }

    /// Allocates a zero-initialized 8-byte aligned buffer with optional guard canaries.
    pub(crate) fn new_zeroed_for(byte_len: usize, guard_id: Option<u64>) -> Self {
        let (data_off, trailing) = if guard_id.is_some() {
            (crate::shadow::GUARD_BYTES, crate::shadow::GUARD_BYTES)
        } else {
            (0, 0)
        };
        let total = data_off + byte_len + trailing;
        let word_count = total.max(1).div_ceil(std::mem::size_of::<u64>());
        let mut buf = Self {
            words: Arc::new(vec![0u64; word_count]),
            data_off,
            byte_len,
            guard_id,
        };
        buf.init_canaries();
        buf
    }

    fn init_canaries(&mut self) {
        let Some(id) = self.guard_id else { return };
        let lead = crate::shadow::canary_bytes(id, false);
        let trail = crate::shadow::canary_bytes(id, true);
        let trail_start = self.data_off + self.byte_len;
        let raw = self.raw_bytes_mut();
        raw[..crate::shadow::GUARD_BYTES].copy_from_slice(&lead);
        raw[trail_start..trail_start + crate::shadow::GUARD_BYTES].copy_from_slice(&trail);
    }

    fn raw_bytes(&self) -> &[u8] {
        let ptr = self.words.as_ptr().cast::<u8>();
        let len = self.words.len() * std::mem::size_of::<u64>();
        // SAFETY: `self.words` is an initialized `Box<[u64]>` of exact byte length `len`.
        unsafe { slice::from_raw_parts(ptr, len) }
    }

    fn raw_bytes_mut(&mut self) -> &mut [u8] {
        // Copy-on-write keeps shared scope snapshots intact if the owning host
        // mutates a buffer while a child still holds an earlier view.
        let ptr = Arc::make_mut(&mut self.words).as_mut_ptr().cast::<u8>();
        let len = self.words.len() * std::mem::size_of::<u64>();
        // SAFETY: `self.words` is an initialized `Box<[u64]>` exclusively borrowed by `&mut self`.
        unsafe { slice::from_raw_parts_mut(ptr, len) }
    }

    /// Returns the shadow guard ID attached to this buffer, if guarded.
    pub(crate) fn guard_id(&self) -> Option<u64> {
        self.guard_id
    }

    /// Logical byte capacity of the user-visible prefix.
    pub(crate) fn byte_len(&self) -> usize {
        self.byte_len
    }

    /// Verifies leading and trailing guard canaries; returns the signed offset of the
    /// first corrupted byte relative to the logical buffer base on mismatch.
    pub(crate) fn verify_canary(&self) -> Result<(), isize> {
        let Some(id) = self.guard_id else {
            return Ok(());
        };
        let lead = crate::shadow::canary_bytes(id, false);
        let trail = crate::shadow::canary_bytes(id, true);
        let raw = self.raw_bytes();
        let g = crate::shadow::GUARD_BYTES;
        for (i, &expected) in lead.iter().enumerate() {
            if raw[i] != expected {
                return Err(i as isize - g as isize);
            }
        }
        let trail_start = self.data_off + self.byte_len;
        for (i, &expected) in trail.iter().enumerate() {
            if raw[trail_start + i] != expected {
                return Err(self.byte_len as isize + i as isize);
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn corrupt_canary_for_test(&mut self, byte_offset: isize) {
        let g = crate::shadow::GUARD_BYTES;
        assert!(self.guard_id.is_some(), "buffer is not guarded");
        let raw_idx = (g as isize + byte_offset) as usize;
        let raw = self.raw_bytes_mut();
        raw[raw_idx] ^= 0xFF;
    }

    /// Returns a mutable byte view over the initialized logical prefix.
    pub(crate) fn as_bytes_mut(&mut self) -> &mut [u8] {
        // Copy-on-write keeps shared scope snapshots intact if the owning host
        // mutates a buffer while a child still holds an earlier view.
        let data_off = self.data_off;
        let byte_len = self.byte_len;
        let ptr = Arc::make_mut(&mut self.words).as_mut_ptr().cast::<u8>();
        // SAFETY: the COW vector holds `data_off + byte_len <= words.len() * 8`
        // initialized bytes, exclusively borrowed by `&mut self`.
        unsafe { slice::from_raw_parts_mut(ptr.add(data_off), byte_len) }
    }

    /// Shares this buffer's storage copy-on-write with a scoped task snapshot.
    pub(crate) fn shared_clone(&self) -> Self {
        Self {
            words: Arc::clone(&self.words),
            data_off: self.data_off,
            byte_len: self.byte_len,
            guard_id: self.guard_id,
        }
    }

    /// Volatile-zeroes logical bytes when this buffer holds the sole `Arc` reference.
    /// Guard canaries outside `data_off..data_off + byte_len` stay untouched.
    pub(crate) fn volatile_zero_if_unique(&mut self) {
        self.volatile_zero_range(0, self.byte_len);
    }

    /// Volatile-zeroes `start..end` within the logical slice when this buffer holds
    /// the sole `Arc` reference, without cloning shared backing storage.
    pub(crate) fn volatile_zero_range(&mut self, start: usize, end: usize) {
        let end = end.min(self.byte_len);
        if start >= end {
            return;
        }
        if let Some(words) = Arc::get_mut(&mut self.words) {
            let base = words.as_mut_ptr().cast::<u8>();
            // SAFETY: exclusive `Arc` owner and `data_off + end <= data_off + byte_len <= words.len() * 8`.
            unsafe {
                let ptr = base.add(self.data_off + start);
                for i in 0..(end - start) {
                    std::ptr::write_volatile(ptr.add(i), 0u8);
                }
            }
            std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Returns an immutable byte view over the initialized logical prefix.
    pub(crate) fn as_bytes(&self) -> &[u8] {
        // SAFETY: `self.words` holds `data_off + byte_len <= words.len() * 8`
        // initialized bytes.
        unsafe {
            let ptr = self.words.as_ptr().cast::<u8>().add(self.data_off);
            slice::from_raw_parts(ptr, self.byte_len)
        }
    }

    /// Returns the stable, 8-byte aligned raw pointer to this buffer's logical storage.
    pub(crate) fn as_mut_ptr(&mut self) -> *mut u8 {
        let data_off = self.data_off;
        let ptr = Arc::make_mut(&mut self.words).as_mut_ptr().cast::<u8>();
        // SAFETY: `data_off` is `0` or `16` (<= backing allocation byte length).
        unsafe { ptr.add(data_off) }
    }
}

/// Copies a UTF-8 string slice from raw `(ptr, len)` into `f`.
pub(crate) fn with_str<R>(ptr: *const u8, len: usize, f: impl FnOnce(&str) -> R) -> Option<R> {
    with_bytes(ptr, len, |b| std::str::from_utf8(b).ok().map(f)).flatten()
}

/// Writes a single `u64` to a raw pointer.
pub(crate) fn write_raw_u64(ptr: *mut u8, val: u64) -> bool {
    with_bytes_mut(ptr, 8, |b| b.copy_from_slice(&val.to_ne_bytes())).is_some()
}

/// Writes a single `u32` to a raw pointer.
pub(crate) fn write_raw_u32(ptr: *mut u8, val: u32) -> bool {
    with_bytes_mut(ptr, 4, |b| b.copy_from_slice(&val.to_ne_bytes())).is_some()
}

/// Writes a single `u8` to a raw pointer.
pub(crate) fn write_raw_u8(ptr: *mut u8, val: u8) -> bool {
    with_bytes_mut(ptr, 1, |b| b[0] = val).is_some()
}

/// Reads a `HandleValue` (`{ table_id: u32, slot: u32, gen: u32 }`) from raw ABI bytes.
pub(crate) fn read_raw_handle(ptr: *const u8) -> Option<slime_vm::HandleValue> {
    with_bytes(ptr, 12, |b| {
        let mut t = [0u8; 4];
        let mut s = [0u8; 4];
        let mut g = [0u8; 4];
        t.copy_from_slice(&b[0..4]);
        s.copy_from_slice(&b[4..8]);
        g.copy_from_slice(&b[8..12]);
        slime_vm::HandleValue {
            table_id: u32::from_ne_bytes(t),
            slot: u32::from_ne_bytes(s),
            gen: u32::from_ne_bytes(g),
        }
    })
}

/// Writes a `HandleValue` (`{ table_id: u32, slot: u32, gen: u32 }`) to raw ABI bytes.
pub(crate) fn write_raw_handle(ptr: *mut u8, h: slime_vm::HandleValue) -> bool {
    with_bytes_mut(ptr, 12, |b| {
        b[0..4].copy_from_slice(&h.table_id.to_ne_bytes());
        b[4..8].copy_from_slice(&h.slot.to_ne_bytes());
        b[8..12].copy_from_slice(&h.gen.to_ne_bytes());
    })
    .is_some()
}

/// Reads a `CapabilityCall` argument buffer when `raw_ptr` points to a scalar or aggregate.
/// Simply forwards to [`with_bytes`] with strict non-null validation.
pub(crate) fn read_arg_bytes<R>(ptr: *const u8, len: usize, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    with_bytes(ptr, len, f)
}

/// Dynamically loaded shared library handle for live Cranelift JIT `extern "c"` FFI calls.
#[cfg(any(unix, windows))]
pub struct DynamicLib {
    handle: *mut std::ffi::c_void,
}

// SAFETY: A library handle is never mutated after construction and is closed once on `Drop`.
#[cfg(any(unix, windows))]
unsafe impl Send for DynamicLib {}
// SAFETY: Shared references to `DynamicLib` perform read-only symbol lookups.
#[cfg(any(unix, windows))]
unsafe impl Sync for DynamicLib {}

#[cfg(unix)]
extern "C" {
    fn dlopen(filename: *const std::ffi::c_char, flags: std::ffi::c_int) -> *mut std::ffi::c_void;
    fn dlsym(
        handle: *mut std::ffi::c_void,
        symbol: *const std::ffi::c_char,
    ) -> *mut std::ffi::c_void;
    fn dlclose(handle: *mut std::ffi::c_void) -> std::ffi::c_int;
}

#[cfg(windows)]
extern "system" {
    fn LoadLibraryA(filename: *const std::ffi::c_char) -> *mut std::ffi::c_void;
    fn GetProcAddress(
        handle: *mut std::ffi::c_void,
        symbol: *const std::ffi::c_char,
    ) -> *mut std::ffi::c_void;
    fn FreeLibrary(handle: *mut std::ffi::c_void) -> i32;
}

#[cfg(unix)]
impl DynamicLib {
    /// Open a shared library (`RTLD_LAZY = 1`).
    pub fn open(path: &str) -> Result<Self, String> {
        let c_path = std::ffi::CString::new(path).map_err(|_| "library path contains NUL")?;
        // SAFETY: `c_path` is a valid NUL-terminated UTF-8 C string; `RTLD_LAZY` is 1 on POSIX.
        let handle = unsafe { dlopen(c_path.as_ptr(), 1) };
        if handle.is_null() {
            return Err(format!("dlopen failed for `{path}`"));
        }
        Ok(Self { handle })
    }

    /// Resolve a C symbol address suitable for `JITBuilder::symbol` or direct invocation.
    pub fn symbol_addr(&self, name: &str) -> Result<*const u8, String> {
        let c_name = std::ffi::CString::new(name).map_err(|_| "symbol name contains NUL")?;
        // SAFETY: `self.handle` is a live handle from `dlopen`; `c_name` is NUL-terminated.
        let ptr = unsafe { dlsym(self.handle, c_name.as_ptr()) };
        if ptr.is_null() {
            return Err(format!("dlsym failed for `{name}`"));
        }
        Ok(ptr.cast::<u8>())
    }
}

#[cfg(windows)]
impl DynamicLib {
    /// Open a DLL through the standard Windows library search path.
    pub fn open(path: &str) -> Result<Self, String> {
        let c_path = std::ffi::CString::new(path).map_err(|_| "library path contains NUL")?;
        // SAFETY: `c_path` is a valid NUL-terminated UTF-8 C string.
        let handle = unsafe { LoadLibraryA(c_path.as_ptr()) };
        if handle.is_null() {
            return Err(format!("LoadLibrary failed for `{path}`"));
        }
        Ok(Self { handle })
    }

    /// Resolve a C symbol address suitable for `JITBuilder::symbol` or direct invocation.
    pub fn symbol_addr(&self, name: &str) -> Result<*const u8, String> {
        let c_name = std::ffi::CString::new(name).map_err(|_| "symbol name contains NUL")?;
        // SAFETY: `self.handle` is a live module handle; `c_name` is NUL-terminated.
        let ptr = unsafe { GetProcAddress(self.handle, c_name.as_ptr()) };
        if ptr.is_null() {
            return Err(format!("GetProcAddress failed for `{name}`"));
        }
        Ok(ptr.cast::<u8>())
    }
}

#[cfg(unix)]
impl Drop for DynamicLib {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` was returned by `dlopen` and is closed exactly once on drop.
            unsafe {
                let _ = dlclose(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

#[cfg(windows)]
impl Drop for DynamicLib {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` was returned by `LoadLibraryA` and is freed once.
            unsafe {
                let _ = FreeLibrary(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

/// Callback registered into `slime_vm::ExternCRegistry` for a dynamically loaded C symbol.
#[cfg(any(unix, windows))]
pub type ExternCThunk = std::sync::Arc<
    dyn Fn(&[slime_vm::Value]) -> Result<slime_vm::Value, String> + Send + Sync,
>;

/// Wrapper keeping a finalized thunk `JITModule` shareable across `Send + Sync` VM callbacks.
#[cfg(any(unix, windows))]
struct PinnedThunkModule(#[allow(dead_code)] OwnedJitModule);
// SAFETY: Finalized RX pages inside `JITModule` are immutable and never mutated after publication.
#[cfg(any(unix, windows))]
unsafe impl Send for PinnedThunkModule {}
// SAFETY: See `PinnedCodeGen`: only immutable RX pages are invoked via `&PinnedThunkModule`.
#[cfg(any(unix, windows))]
unsafe impl Sync for PinnedThunkModule {}

/// Compiles one Cranelift thunk per `(ExternFnDef, symbol_addr)` pair inside a single shared
/// `JITModule`, returning safe-API callbacks for `slime_vm::ExternCRegistry`.
///
/// Each returned closure retains an `Arc<DynamicLib>` clone of every backing library so the
/// resolved symbol addresses remain valid for the entire lifetime of the callback.
#[cfg(any(unix, windows))]
pub fn build_extern_c_thunks_from_libs(
    exts: &[&slime_mir::ExternFnDef],
    libs: &[std::sync::Arc<DynamicLib>],
) -> Result<Vec<(String, ExternCThunk)>, String> {
    let mut entries = Vec::new();
    for &ext in exts {
        if let Some(lib) = libs.iter().find(|l| l.symbol_addr(&ext.symbol).is_ok()) {
            let addr = lib.symbol_addr(&ext.symbol)?;
            entries.push((ext, addr));
        }
    }
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let keep_libs: std::sync::Arc<[std::sync::Arc<DynamicLib>]> = libs.iter().cloned().collect();
    // SAFETY: Every `addr` comes from `dlsym` on a library retained inside `keep_libs`,
    // and each returned closure clones `keep_libs` so `dlclose` cannot run while callable.
    let raw = unsafe { build_extern_c_thunks(&entries)? };
    Ok(raw
        .into_iter()
        .map(|(sym, cb)| {
            let pinned_libs = std::sync::Arc::clone(&keep_libs);
            let wrapped: ExternCThunk = std::sync::Arc::new(move |args| {
                let _keep = &pinned_libs;
                cb(args)
            });
            (sym, wrapped)
        })
        .collect())
}

/// Compiles one Cranelift thunk per `(ExternFnDef, symbol_addr)` pair inside a single shared
/// `JITModule`, returning safe-API callbacks for `slime_vm::ExternCRegistry`.
///
/// # Safety
/// Every `addr` must point to a live C function whose ABI matches `ext`, and the caller must
/// keep the owning [`DynamicLib`] alive for as long as any returned callback can be invoked.
#[cfg(any(unix, windows))]
#[allow(clippy::type_complexity)]
pub unsafe fn build_extern_c_thunks(
    entries: &[(&slime_mir::ExternFnDef, *const u8)],
) -> Result<Vec<(String, ExternCThunk)>, String> {
    use cranelift_codegen::ir::{types, AbiParam, InstBuilder, MemFlagsData};
    use cranelift_codegen::settings::{self, Configurable};
    use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
    use cranelift_jit::JITBuilder;
    use cranelift_module::{Linkage, Module as _};
    use slime_mir::Type;
    use slime_vm::Value;

    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let mut flag_builder = settings::builder();
    flag_builder.set("use_colocated_libcalls", "false").map_err(|e| e.to_string())?;
    flag_builder.set("is_pic", "false").map_err(|e| e.to_string())?;
    #[cfg(windows)]
    enable_stack_probes(&mut flag_builder)?;
    let isa = cranelift_native::builder()
        .map_err(|e| e.to_string())?
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| e.to_string())?;
    let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    for (i, &(_, addr)) in entries.iter().enumerate() {
        builder.symbol(format!("__slime_vm_ext_{i}"), addr);
    }
    let mut owner = OwnedJitModule::new(builder);
    let jit = owner.building();
    let ptr_ty = jit.target_config().pointer_type();
    let target_cfg = jit.target_config();
    let mut fb_ctx = FunctionBuilderContext::new();
    let mut thunk_ids = Vec::with_capacity(entries.len());

    let cl_ty = |ty: &Type| -> Result<Option<cranelift_codegen::ir::Type>, String> {
        match ty {
            Type::Unit => Ok(None),
            Type::Bool | Type::I32 | Type::U32 => Ok(Some(types::I32)),
            Type::I64 | Type::U64 => Ok(Some(types::I64)),
            Type::F32 => Ok(Some(types::F32)),
            Type::F64 => Ok(Some(types::F64)),
            Type::Ref { .. } => Ok(Some(ptr_ty)),
            other => Err(format!("unsupported extern \"c\" ABI type {other:?}")),
        }
    };

    for (i, &(ext, _)) in entries.iter().enumerate() {
        let mut ext_sig = jit.make_signature();
        for p in &ext.params {
            if let Some(ct) = cl_ty(p)? {
                ext_sig.params.push(AbiParam::new(ct));
            }
        }
        let ret_cl = cl_ty(&ext.ret)?;
        if let Some(rt) = ret_cl {
            ext_sig.returns.push(AbiParam::new(rt));
        }
        let ext_fid = jit
            .declare_function(&format!("__slime_vm_ext_{i}"), Linkage::Import, &ext_sig)
            .map_err(|e| format!("declare extern `{}` failed: {e}", ext.symbol))?;
        let mut wrap_sig = jit.make_signature();
        wrap_sig.params.push(AbiParam::new(ptr_ty));
        wrap_sig.params.push(AbiParam::new(ptr_ty));
        let wrap_fid = jit
            .declare_function(&format!("__slime_vm_thunk_{i}"), Linkage::Export, &wrap_sig)
            .map_err(|e| format!("declare thunk `{}` failed: {e}", ext.symbol))?;
        let mut ctx = jit.make_context();
        ctx.func.signature = wrap_sig;
        {
            let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
            let entry = fb.create_block();
            fb.append_block_params_for_function_params(entry);
            fb.switch_to_block(entry);
            let args_ptr = fb.block_params(entry)[0];
            let ret_ptr = fb.block_params(entry)[1];
            let ext_ref = jit.declare_func_in_func(ext_fid, fb.func);
            let mut call_args = Vec::with_capacity(ext.params.len());
            for (j, p) in ext.params.iter().enumerate() {
                let raw = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, (j as i32) * 8);
                match p {
                    Type::Unit => {}
                    Type::Bool | Type::I32 | Type::U32 => call_args.push(fb.ins().ireduce(types::I32, raw)),
                    Type::I64 | Type::U64 | Type::Ref { .. } => call_args.push(raw),
                    Type::F32 => {
                        let b = fb.ins().ireduce(types::I32, raw);
                        call_args.push(fb.ins().bitcast(types::F32, MemFlagsData::new(), b));
                    }
                    Type::F64 => call_args.push(fb.ins().bitcast(types::F64, MemFlagsData::new(), raw)),
                    other => return Err(format!("unsupported extern arg {other:?}")),
                }
            }
            let call = fb.ins().call(ext_ref, &call_args);
            if let Some(rt) = ret_cl {
                let rv = fb.inst_results(call)[0];
                let word = match rt {
                    types::I32 => fb.ins().uextend(types::I64, rv),
                    types::F32 => {
                        let b = fb.ins().bitcast(types::I32, MemFlagsData::new(), rv);
                        fb.ins().uextend(types::I64, b)
                    }
                    types::F64 => fb.ins().bitcast(types::I64, MemFlagsData::new(), rv),
                    _ => rv,
                };
                fb.ins().store(MemFlagsData::new(), word, ret_ptr, 0);
            }
            fb.ins().return_(&[]);
            fb.seal_block(entry);
            fb.finalize(target_cfg);
        }
        jit.define_function(wrap_fid, &mut ctx)
            .map_err(|e| format!("define thunk `{}` failed: {e}", ext.symbol))?;
        thunk_ids.push(wrap_fid);
    }

    jit.finalize_definitions()
        .map_err(|e| format!("finalize extern thunks failed: {e}"))?;
    let addrs: Vec<usize> = thunk_ids
        .into_iter()
        .map(|fid| jit.get_finalized_function(fid) as usize)
        .collect();
    let pinned = std::sync::Arc::new(PinnedThunkModule(owner));
    let mut out = Vec::with_capacity(entries.len());
    for (&(ext, _), fn_addr) in entries.iter().zip(addrs) {
        let params = ext.params.clone();
        let ret_ty = ext.ret.clone();
        let sym = ext.symbol.clone();
        let keep = std::sync::Arc::clone(&pinned);
        let cb: ExternCThunk = std::sync::Arc::new(move |vals: &[Value]| -> Result<Value, String> {
            let _keep = &keep;
            if vals.len() != params.len() {
                return Err(format!(
                    "extern \"c\" `{sym}` expects {} arg(s), got {}",
                    params.len(),
                    vals.len()
                ));
            }
            let mut words = Vec::with_capacity(params.len());
            for (v, pty) in vals.iter().zip(&params) {
                let w = match (pty, v) {
                    (Type::Unit, Value::Unit) => 0u64,
                    (Type::Bool, Value::Bool(b)) => u64::from(*b),
                    (Type::I32, Value::I32(n)) => *n as i64 as u64,
                    (Type::U32, Value::U32(n)) => u64::from(*n),
                    (Type::I64, Value::I64(n)) => *n as u64,
                    (Type::U64, Value::U64(n)) => *n,
                    (Type::Ref { .. }, Value::U64(n)) => *n,
                    (Type::F32, Value::F32(f)) => u64::from(f.to_bits()),
                    (Type::F64, Value::F64(f)) => f.to_bits(),
                    _ => return Err(format!("extern \"c\" `{sym}` arg mismatch: expected {pty:?}, got {v:?}")),
                };
                words.push(w);
            }
            let mut ret_word = 0u64;
            // SAFETY: `fn_addr` points to a finalized thunk pinned by `_keep`, and `words` /
            // `ret_word` match the exact `(const u64*, u64*)` thunk signature.
            unsafe {
                let f: unsafe extern "C" fn(*const u64, *mut u64) = std::mem::transmute(fn_addr);
                f(words.as_ptr(), &mut ret_word);
            }
            Ok(match ret_ty {
                Type::Unit => Value::Unit,
                Type::Bool => Value::Bool((ret_word & 1) != 0),
                Type::I32 => Value::I32(ret_word as u32 as i32),
                Type::U32 => Value::U32(ret_word as u32),
                Type::I64 => Value::I64(ret_word as i64),
                Type::U64 | Type::Ref { .. } => Value::U64(ret_word),
                Type::F32 => Value::F32(f32::from_bits(ret_word as u32)),
                Type::F64 => Value::F64(f64::from_bits(ret_word)),
                ref other => return Err(format!("unsupported extern \"c\" return type {other:?}")),
            })
        });
        out.push((ext.symbol.clone(), cb));
    }
    Ok(out)
}

#[cfg(test)]
mod tests;


// Unit tests only. Count Rust allocations on the calling thread, independently
// of the Slime heap counter. Thread-local storage has no allocator dependencies.
#[cfg(test)]
pub(crate) mod allocation_probe;

/// Lightweight stackful cooperative fiber for JIT `Chan.{recv_wait,send_wait}` parking.
/// Releases the fixed `TaskPool` worker thread immediately without spawning extra OS threads
/// or reading `thread_local!` state across migrations.
pub(crate) mod fiber;
