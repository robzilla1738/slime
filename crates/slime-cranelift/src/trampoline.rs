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
#![allow(unsafe_code)]

use std::ptr::{self, NonNull};
use std::slice;
use std::sync::atomic::{AtomicUsize, Ordering};

use cranelift_jit::JITModule;
use slime_mir::{FuncId, Span, TrapCode};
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
            _module: module,
            generation,
        }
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
/// Byte offset of `max_call_depth` within [`JitContext`].
pub const CTX_MAX_CALL_DEPTH_OFF: i32 = 36;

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

/// Type-erased scoped capability provider pointer that automatically clears on drop.
#[derive(Default)]
pub struct ScopedCapsSlot {
    ptr: Option<NonNull<dyn CapabilityProvider + 'static>>,
}

impl ScopedCapsSlot {
    /// Runs `f` with `caps` installed for the dynamic extent of `f`.
    /// The slot is restored even if `f` unwinds.
    pub(crate) fn with_caps<R>(&mut self, caps: &mut dyn CapabilityProvider, f: impl FnOnce(&mut Self) -> R) -> R {
        struct Guard<'a> {
            slot: *mut ScopedCapsSlot,
            prev: Option<NonNull<dyn CapabilityProvider + 'static>>,
            _marker: std::marker::PhantomData<&'a mut ()>,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                // SAFETY: `Guard` lives strictly inside `with_caps`, where `slot`
                // points to the caller's `&mut ScopedCapsSlot` and no other reference
                // to it is held across `drop`.
                unsafe {
                    (*self.slot).ptr = self.prev;
                }
            }
        }
        let raw: *mut (dyn CapabilityProvider + '_) = caps;
        // SAFETY: We erase the lifetime solely while `Guard` is alive on this stack
        // frame; `Guard::drop` unconditionally restores `prev` before `caps` can end.
        let erased: *mut (dyn CapabilityProvider + 'static) =
            unsafe { std::mem::transmute::<*mut (dyn CapabilityProvider + '_), *mut (dyn CapabilityProvider + 'static)>(raw) };
        let Some(nn) = NonNull::new(erased) else {
            return f(self);
        };
        let prev = self.ptr.replace(nn);
        let slot_ptr: *mut ScopedCapsSlot = self;
        let guard = Guard {
            slot: slot_ptr,
            prev,
            _marker: std::marker::PhantomData,
        };
        // SAFETY: `guard.slot` is valid for the entire duration of `f`; callers access
        // it only through `call_provider` when no outer borrow overlaps.
        let result = unsafe { f(&mut *guard.slot) };
        drop(guard);
        result
    }

    /// Temporarily lends `&mut dyn CapabilityProvider` to `f` if a provider is active.
    pub(crate) fn call_provider<R>(&mut self, f: impl FnOnce(&mut dyn CapabilityProvider) -> R) -> Option<R> {
        let ptr = self.ptr?;
        // SAFETY: `ptr` was installed by `with_caps` for a dynamic scope strictly
        // enclosing this call, and we yield `&mut` solely inside `f`.
        let caps = unsafe { &mut *ptr.as_ptr() };
        Some(f(caps))
    }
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
    let mut ctx = JitContext {
        dispatch_table: dispatch.as_ptr(),
        dispatch_len: dispatch.len() as u64,
        trap_span_file: 0,
        trap_span_start: 0,
        trap_span_end: 0,
        trap_code: 0,
        call_depth: 0,
        max_call_depth,
        host_ptr: ptr::from_mut(host),
        edit_words: dispatch.edit_words.as_ptr(),
    };
    f(ptr::from_mut(&mut ctx))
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

/// Reads the last recorded trap span from `ctx_ptr`.
pub(crate) fn read_trap_span(ctx_ptr: *mut JitContext) -> Span {
    if ctx_ptr.is_null() {
        return Span::synthetic();
    }
    // SAFETY: `ctx_ptr` is valid for the duration of `with_scoped_host`.
    unsafe {
        Span::new(
            (*ctx_ptr).trap_span_file,
            (*ctx_ptr).trap_span_start,
            (*ctx_ptr).trap_span_end,
        )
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
    words: Box<[u64]>,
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
            words: words.into_boxed_slice(),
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
            words: vec![0u64; word_count].into_boxed_slice(),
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
        let ptr = self.words.as_mut_ptr().cast::<u8>();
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
        // SAFETY: `self.words` holds `data_off + byte_len <= words.len() * 8`
        // initialized bytes, exclusively borrowed by `&mut self`.
        unsafe {
            let ptr = self.words.as_mut_ptr().cast::<u8>().add(self.data_off);
            slice::from_raw_parts_mut(ptr, self.byte_len)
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
        // SAFETY: `self.data_off` is `0` or `16` (<= backing allocation byte length).
        unsafe { self.words.as_mut_ptr().cast::<u8>().add(self.data_off) }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_and_slice_guards_reject_invalid_inputs() {
        let dt = DispatchTable::new(2);
        assert_eq!(dt.len(), 2);
        assert!(!dt.is_empty());
        assert_eq!(dt.load(FuncId(0)), 0);
        assert_eq!(dt.load(FuncId(9)), 0);

        let mut ret = [0u8; 4];
        assert_eq!(call_dispatch(ptr::null_mut(), 0, &[], &mut ret), TrapCode::Panic as u32);
        assert!(with_bytes(ptr::null(), 4, |_| ()).is_none());
        assert!(with_bytes(ptr::null(), 0, |b| b.len()) == Some(0));
        assert!(with_bytes_mut(ptr::null_mut(), 4, |_| ()).is_none());
        assert!(with_bytes_mut(ptr::null_mut(), 0, |b| b.len()) == Some(0));
        assert!(with_u32_slice(ptr::null(), 1, |_| ()).is_none());
        assert!(with_u64_slice(ptr::null(), 1, |_| ()).is_none());

        // Deliberately unaligned pointer must be rejected cleanly before slice::from_raw_parts.
        let backing = [0u8; 16];
        // SAFETY: offset +1 stays strictly within `backing`.
        let unaligned_u32 = unsafe { backing.as_ptr().add(1) }.cast::<u32>();
        let unaligned_u64 = unsafe { backing.as_ptr().add(1) }.cast::<u64>();
        assert!(with_u32_slice(unaligned_u32, 1, |_| ()).is_none());
        assert!(with_u64_slice(unaligned_u64, 1, |_| ()).is_none());
    }
}

// Unit tests only. Count Rust allocations on the calling thread, independently
// of the Slime heap counter. Thread-local storage has no allocator dependencies.
#[cfg(test)]
pub(crate) mod allocation_probe;
