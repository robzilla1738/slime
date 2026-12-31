//! Safe C-ABI wake adapter mapping foreign async wake hooks onto parked `TaskPool` tasks.
//!
//! Matches the `rust_bind` generated shim contract (`slime_<crate>_set_wake_hook`):
//! `extern "C" fn(hook_ctx: *mut core::ffi::c_void, task_id: u64)`.
//! Backed by an integer-token registry so `#![forbid(unsafe_code)]` holds, late
//! calls from foreign worker threads after [`ForeignWakeHook`] drops are safe no-ops,
//! panics inside `WakeFn` cannot unwind across the C boundary, and wraparound on
//! 32-bit targets never overwrites a live entry.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{LazyLock, Mutex};

use crate::frame::TaskId;
use crate::sync::WakeFn;

/// C-ABI wake callback signature expected by `rust_bind`'s `SlimeWakeFn`.
pub type ForeignWakeFn = extern "C" fn(*mut c_void, u64);

struct Registry {
    next_token: usize,
    hooks: BTreeMap<usize, WakeFn>,
}

static HOOK_REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| {
    Mutex::new(Registry {
        next_token: 1,
        hooks: BTreeMap::new(),
    })
});

/// Trampoline passed to `slime_<crate>_set_wake_hook` alongside [`ForeignWakeHook::context`].
///
/// Looks up and clones the [`WakeFn`] under a brief lock, drops the lock before
/// waking `TaskId(task_id)` (avoiding lock-ordering deadlocks), contains panics
/// before returning to C, and ignores null, unknown, or dropped tokens.
pub extern "C" fn foreign_wake_trampoline(hook_ctx: *mut c_void, task_id: u64) {
    let token = hook_ctx as usize;
    if token == 0 {
        return;
    }
    let wake = HOOK_REGISTRY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .hooks
        .get(&token)
        .cloned();
    if let Some(wake) = wake {
        let _ = catch_unwind(AssertUnwindSafe(|| wake(TaskId(task_id))));
    }
}

/// Registered foreign wake bridge bound to one [`crate::TaskPool`] waker.
///
/// Unregisters on drop so foreign worker threads holding stale `(callback, context)`
/// pairs can never trigger use-after-free.
pub struct ForeignWakeHook {
    token: usize,
}

impl ForeignWakeHook {
    /// Register `wake` in the safe token table and return its RAII bridge handle.
    pub fn new(wake: WakeFn) -> Self {
        let mut reg = HOOK_REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let mut token = reg.next_token;
        while token == 0 || reg.hooks.contains_key(&token) {
            token = token.wrapping_add(1);
        }
        reg.next_token = token.wrapping_add(1);
        if reg.next_token == 0 {
            reg.next_token = 1;
        }
        reg.hooks.insert(token, wake);
        Self { token }
    }

    /// C-ABI callback pointer suitable for `slime_<crate>_set_wake_hook(Some(cb), ctx)`.
    pub const fn callback(&self) -> ForeignWakeFn {
        foreign_wake_trampoline
    }

    /// Opaque token encoded as `hook_ctx` for [`Self::callback`].
    pub const fn context(&self) -> *mut c_void {
        self.token as *mut c_void
    }

    /// Numeric token identifying this registration (non-zero while live).
    pub const fn token(&self) -> usize {
        self.token
    }

    /// Invoke the registered trampoline directly for `task_id`.
    pub fn wake(&self, task_id: u64) {
        foreign_wake_trampoline(self.context(), task_id);
    }
}

impl Drop for ForeignWakeHook {
    fn drop(&mut self) {
        HOOK_REGISTRY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .hooks
            .remove(&self.token);
    }
}
