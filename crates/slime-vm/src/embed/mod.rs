//! Reentrant embedded host API for Slime (`X10`).
//!
//! Provides isolated VM instances with deterministic inputs, bounded memory
//! and work (fuel), cooperative cancellation, rollback-safe hot replacement,
//! explicit default-deny capability grants, a separate trust model for native
//! plugins, and unified call recording.

mod host;
mod record;
mod trust;

pub use host::{
    EmbedHost, HostCallCtx, HostHandler, InstanceSpec, InstanceStats, ModuleValidator,
    NoHostHandler, StateMigration,
};
pub use record::{CallRecordKind, HostCallRecord, PluginRecording};
pub use trust::{NativePluginSlot, NativeTrustMode, PluginKind, validate_sha256_hex};

use std::collections::BTreeSet;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use slime_mir::{Span, TrapCode};

/// Stable identifier of an isolated guest instance inside [`EmbedHost`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InstanceId(pub u64);

impl fmt::Display for InstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "instance#{}", self.0)
    }
}

/// Lock-free cooperative cancellation token shared between host and guest.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// Creates a new uncancelled token.
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    /// Requests cooperative cancellation of any active call using this token.
    #[inline]
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Clears a prior cancellation request before starting a fresh call.
    #[inline]
    pub fn reset(&self) {
        self.0.store(false, Ordering::Release);
    }

    /// Returns `true` if cancellation has been requested.
    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Resource bounds enforced on every embedded guest instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostLimits {
    /// Maximum VM instruction steps allowed per top-level call (including reentrant calls).
    pub max_fuel: u64,
    /// Maximum reserved VM allocation bytes for the instance.
    pub max_memory_bytes: u64,
    /// Maximum MIR call-stack depth.
    pub max_call_depth: usize,
    /// Maximum nested host->guest reentrancy depth.
    pub max_reentrancy_depth: usize,
    /// Maximum host capability invocations permitted per top-level call.
    pub max_host_calls: u64,
    /// Maximum records retained in the host recording ring/log.
    pub max_record_events: usize,
}

impl Default for HostLimits {
    fn default() -> Self {
        Self {
            max_fuel: 1_000_000,
            max_memory_bytes: 16 * 1024 * 1024,
            max_call_depth: slime_mir::DEFAULT_MAX_CALL_DEPTH as usize,
            max_reentrancy_depth: 16,
            max_host_calls: 10_000,
            max_record_events: 8_192,
        }
    }
}

impl HostLimits {
    /// Rejects zero bounds that would make execution or tracking ill-defined.
    pub fn validate(&self) -> Result<(), EmbedError> {
        if self.max_fuel == 0 {
            return Err(EmbedError::InvalidPlugin {
                reason: "max_fuel must be >= 1".into(),
            });
        }
        if self.max_memory_bytes == 0 {
            return Err(EmbedError::InvalidPlugin {
                reason: "max_memory_bytes must be >= 1".into(),
            });
        }
        if self.max_call_depth == 0 {
            return Err(EmbedError::InvalidPlugin {
                reason: "max_call_depth must be >= 1".into(),
            });
        }
        if self.max_host_calls == 0 {
            return Err(EmbedError::InvalidPlugin {
                reason: "max_host_calls must be >= 1".into(),
            });
        }
        Ok(())
    }
}

/// Explicit capability grant for a guest instance (default-deny).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityGrant {
    /// Capability namespace (for example `"Clock"`, `"Editor"`, or `"Fs"`).
    pub cap: String,
    /// Allowed method names; empty means no methods are permitted.
    pub methods: BTreeSet<String>,
    /// Explicit opt-in allowing every method in `cap`.
    pub allow_all_methods: bool,
}

impl CapabilityGrant {
    /// Grants only the listed methods on `cap`.
    pub fn methods<I, S>(cap: impl Into<String>, methods: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            cap: cap.into(),
            methods: methods.into_iter().map(Into::into).collect(),
            allow_all_methods: false,
        }
    }

    /// Explicitly grants every method on `cap`.
    pub fn wildcard(cap: impl Into<String>) -> Self {
        Self {
            cap: cap.into(),
            methods: BTreeSet::new(),
            allow_all_methods: true,
        }
    }

    /// Returns `true` when this grant permits invoking `cap.method`.
    pub fn allows(&self, cap: &str, method: &str) -> bool {
        self.cap == cap && (self.allow_all_methods || self.methods.contains(method))
    }
}

/// Explicit deterministic inputs seeded into an embedded guest instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DeterminismSeed {
    /// Initial virtual monotonic clock in nanoseconds.
    pub virtual_clock_ns: u64,
    /// Initial SplitMix64 PRNG seed.
    pub rng_seed: u64,
    /// Caller-chosen digest identifying the input snapshot for offline parity checks.
    pub input_digest: u64,
}

impl DeterminismSeed {
    /// Deterministic SplitMix64 step advancing `state` and returning the next `u64`.
    pub fn next_u64(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// Structured error returned by [`EmbedHost`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmbedError {
    /// Referenced instance ID does not exist.
    InstanceNotFound(InstanceId),
    /// Referenced instance is already active on the call stack (mutual cycle).
    InstanceBusy(InstanceId),
    /// Referenced guest function name does not exist in the instance module.
    FunctionNotFound {
        instance: InstanceId,
        function: String,
    },
    /// Guest attempted to call a capability/method outside its explicit grants.
    CapabilityDenied {
        instance: InstanceId,
        cap: String,
        method: String,
    },
    /// Cooperative cancellation token was triggered.
    Cancelled { instance: InstanceId },
    /// Work/instruction fuel budget was exhausted.
    FuelExhausted {
        instance: InstanceId,
        used: u64,
        limit: u64,
    },
    /// Memory budget was exceeded.
    MemoryExhausted {
        instance: InstanceId,
        used: u64,
        limit: u64,
    },
    /// Per-call host capability invocation limit was exceeded.
    HostCallLimitExceeded {
        instance: InstanceId,
        used: u64,
        limit: u64,
    },
    /// Host->guest reentrancy exceeded `max_reentrancy_depth`.
    ReentrancyLimitExceeded {
        instance: InstanceId,
        depth: usize,
        limit: usize,
    },
    /// Guest trapped at runtime without affecting neighboring instances.
    GuestTrap {
        instance: InstanceId,
        code: TrapCode,
        message: String,
        span: Span,
    },
    /// Hot replacement failed validation or initialization; previous guest remains active.
    HotReplaceFailed {
        instance: InstanceId,
        reason: String,
    },
    /// Native plugin rejected by the separate native trust policy.
    NativeTrustDenied { reason: String },
    /// Plugin descriptor or resource configuration was invalid.
    InvalidPlugin { reason: String },
    /// Other host/runtime failure.
    Runtime(String),
}

impl fmt::Display for EmbedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InstanceNotFound(id) => write!(f, "{id} not found"),
            Self::InstanceBusy(id) => write!(f, "{id} is already active (reentrant cycle)"),
            Self::FunctionNotFound { instance, function } => {
                write!(f, "function `{function}` not found in {instance}")
            }
            Self::CapabilityDenied {
                instance,
                cap,
                method,
            } => write!(f, "{instance} denied undeclared capability `{cap}.{method}`"),
            Self::Cancelled { instance } => write!(f, "{instance} cancelled cooperatively"),
            Self::FuelExhausted {
                instance,
                used,
                limit,
            } => write!(f, "{instance} exhausted fuel ({used}/{limit})"),
            Self::MemoryExhausted {
                instance,
                used,
                limit,
            } => write!(f, "{instance} exhausted memory ({used}/{limit} bytes)"),
            Self::HostCallLimitExceeded {
                instance,
                used,
                limit,
            } => write!(f, "{instance} exceeded host call limit ({used}/{limit})"),
            Self::ReentrancyLimitExceeded {
                instance,
                depth,
                limit,
            } => write!(f, "{instance} exceeded reentrancy limit ({depth}/{limit})"),
            Self::GuestTrap {
                instance,
                code,
                message,
                span,
            } => write!(f, "{instance} trapped {code:?} ({}): {message} at {span}", *code as u32),
            Self::HotReplaceFailed { instance, reason } => {
                write!(f, "{instance} hot replace failed (previous guest kept): {reason}")
            }
            Self::NativeTrustDenied { reason } => write!(f, "native trust denied: {reason}"),
            Self::InvalidPlugin { reason } => write!(f, "invalid plugin: {reason}"),
            Self::Runtime(msg) => write!(f, "embed runtime error: {msg}"),
        }
    }
}

impl std::error::Error for EmbedError {}
