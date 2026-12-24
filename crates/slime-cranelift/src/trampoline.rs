//! Strictly isolated `unsafe` boundary for Cranelift JIT execution.
//!
//! ALL `unsafe` code in `slime-cranelift` lives in this module. Every other
//! module in the crate stays 100% safe Rust under `#![deny(unsafe_code)]`.
//!
//! Safety invariants:
//! 1. Every compiled MIR function uses the single uniform C ABI:
//!    `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.
//! 2. Code pointers stored in [`DispatchTable`] originate exclusively from
//!    finalized `cranelift_jit::JITModule` instances that remain alive while any
//!    slot references them.
//! 3. `JitContext::host_ptr` is populated only within [`with_scoped_host`] and
//!    never escapes the call frame. Re-entrant callbacks drop any `&mut JitHostState`
//!    borrow before calling back into JIT code (avoiding overlapping mutable borrows).
//! 4. Scoped raw slice helpers ([`with_bytes`], [`with_bytes_mut`], [`with_u64_slice`])
//!    never expose `'static` references, so borrowed views cannot outlive the FFI call.

#![allow(unsafe_code)]

use std::ptr::{self, NonNull};
use std::slice;
use std::sync::atomic::{AtomicUsize, Ordering};

use slime_mir::{FuncId, Span, TrapCode};
use slime_vm::CapabilityProvider;

use crate::runtime::JitHostState;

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
}

/// Pinned indirect function dispatch table enabling atomic O(1) hot-swapping.
///
/// Because `slots` is a `Box<[AtomicUsize]>`, its backing heap pointer remains
/// stable across moves of `LiveSession` or `JitModule`.
pub struct DispatchTable {
    slots: Box<[AtomicUsize]>,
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
        }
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
    // SAFETY: `code_addr` was loaded from a `DispatchTable` populated strictly with
    // finalized `JITModule` function pointers matching `JitFn`. The owning `JITModule`
    // outlives this call because `LiveSession` only swaps under `&mut self` when no
    // call is active and retains modules referenced by any dispatch slot.
    unsafe {
        let func: JitFn = std::mem::transmute::<usize, JitFn>(code_addr);
        func(ctx_ptr, args_ptr, ret_ptr)
    }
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
pub struct AlignedBuf {
    words: Box<[u64]>,
    byte_len: usize,
}

impl AlignedBuf {
    /// Allocates a zero-initialized 8-byte aligned buffer holding at least `byte_len` bytes.
    pub(crate) fn new_zeroed(byte_len: usize) -> Self {
        let len = byte_len.max(1);
        let word_count = len.div_ceil(std::mem::size_of::<u64>());
        Self {
            words: vec![0u64; word_count].into_boxed_slice(),
            byte_len,
        }
    }

    /// Returns a mutable byte view over the initialized logical prefix.
    pub(crate) fn as_bytes_mut(&mut self) -> &mut [u8] {
        let ptr = self.words.as_mut_ptr().cast::<u8>();
        let len = self.byte_len;
        // SAFETY: `self.words` holds `byte_len.max(1).div_ceil(8) * 8 >= byte_len`
        // initialized zero bytes, exclusively borrowed by `&mut self`.
        unsafe { slice::from_raw_parts_mut(ptr, len) }
    }

    /// Returns an immutable byte view over the initialized logical prefix.
    pub(crate) fn as_bytes(&self) -> &[u8] {
        let ptr = self.words.as_ptr().cast::<u8>();
        let len = self.byte_len;
        // SAFETY: `self.words` holds at least `byte_len` initialized bytes.
        unsafe { slice::from_raw_parts(ptr, len) }
    }

    /// Returns the stable, 8-byte aligned raw pointer to this buffer's heap storage.
    pub(crate) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.words.as_mut_ptr().cast::<u8>()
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
