//! Pure safe Rust (`#![forbid(unsafe_code)]`) process lifecycle capability:
//! typed signals (`Interrupt`, `Terminate`, `Reload`, `ConsoleClose`), double-signal
//! escalation, bounded clean shutdown coordinator, and canonical exit reasons.
//!
//! Discriminants and reason strings match `runtime/slime-rt-io/lifecycle/slime_lifecycle.h`
//! and `std/process/src/lib.slime` verbatim.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Cross-platform typed process signal notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum SignalKind {
    /// POSIX `SIGINT`; Windows `CTRL_C_EVENT` / `CTRL_BREAK_EVENT`.
    Interrupt = 1,
    /// POSIX `SIGTERM`; Windows `SIGTERM`.
    Terminate = 2,
    /// POSIX `SIGHUP` (default reload mode) or explicit reload trigger.
    Reload = 3,
    /// Windows `CTRL_CLOSE_EVENT` / `CTRL_LOGOFF_EVENT` / `CTRL_SHUTDOWN_EVENT`;
    /// POSIX `SIGHUP` when `hup_closes_console` is enabled.
    ConsoleClose = 4,
}

impl SignalKind {
    /// Decode from the shared C11/Slime discriminant (`1..=4`).
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::Interrupt),
            2 => Some(Self::Terminate),
            3 => Some(Self::Reload),
            4 => Some(Self::ConsoleClose),
            _ => None,
        }
    }

    /// Canonical name recorded in `.slimerun` headers.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interrupt => "interrupt",
            Self::Terminate => "terminate",
            Self::Reload => "reload",
            Self::ConsoleClose => "console_close",
        }
    }
}

/// Monotonic bounded-shutdown lifecycle phase.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ShutdownPhase {
    /// Normal active service execution.
    #[default]
    Running = 0,
    /// Admission stopped; draining already-accepted work.
    Draining = 1,
    /// Escalated shutdown cancelling remaining tasks.
    Cancelling = 2,
    /// Flushing storage and recordings.
    Flushing = 3,
    /// Drain deadline elapsed before all tasks finished.
    TimedOut = 4,
    /// Shutdown completed.
    Stopped = 5,
}

/// Canonical process exit reason matching `slime_exit_reason_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExitReason {
    /// Normal completion without a fatal signal.
    Normal,
    /// Single interrupt (`SIGINT`, `CTRL_C_EVENT`, `CTRL_BREAK_EVENT`).
    Interrupt,
    /// Single terminate (`SIGTERM`).
    Terminate,
    /// Reload (`SIGHUP` default mode).
    Reload,
    /// Single console close (`CTRL_CLOSE_EVENT`/`LOGOFF`/`SHUTDOWN` or HUP-as-console).
    ConsoleClose,
    /// Escalated second interrupt signal.
    InterruptTwice,
    /// Escalated second terminate signal.
    TerminateTwice,
    /// Escalated second console close signal.
    ConsoleCloseTwice,
    /// Bounded shutdown drain exceeded its limit.
    ShutdownTimeout,
    /// Abrupt external kill (`SIGKILL` / `TerminateProcess`).
    Killed,
}

impl ExitReason {
    /// Numeric discriminant matching `slime_lifecycle.h` (`0..=9`).
    pub const fn code(self) -> u32 {
        match self {
            Self::Normal => 0,
            Self::Interrupt => 1,
            Self::Terminate => 2,
            Self::Reload => 3,
            Self::ConsoleClose => 4,
            Self::InterruptTwice => 5,
            Self::TerminateTwice => 6,
            Self::ConsoleCloseTwice => 7,
            Self::ShutdownTimeout => 8,
            Self::Killed => 9,
        }
    }

    /// Canonical reason name matching `.slimerun` headers.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Interrupt => "interrupt",
            Self::Terminate => "terminate",
            Self::Reload => "reload",
            Self::ConsoleClose => "console_close",
            Self::InterruptTwice => "interrupt_twice",
            Self::TerminateTwice => "terminate_twice",
            Self::ConsoleCloseTwice => "console_close_twice",
            Self::ShutdownTimeout => "shutdown_timeout",
            Self::Killed => "killed",
        }
    }

    /// Exit code following POSIX `128 + signo`, `124` for timeout, `137` for kill.
    /// When `graceful_zero` is `true`, single non-escalated shutdowns return `0`
    /// to preserve W5 compatibility.
    pub const fn exit_code(self, graceful_zero: bool) -> i32 {
        if graceful_zero
            && matches!(
                self,
                Self::Normal | Self::Interrupt | Self::Terminate | Self::ConsoleClose
            )
        {
            return 0;
        }
        match self {
            Self::Normal => 0,
            Self::Interrupt | Self::InterruptTwice => 130,
            Self::Terminate | Self::TerminateTwice => 143,
            Self::Reload | Self::ConsoleClose | Self::ConsoleCloseTwice => 129,
            Self::ShutdownTimeout => 124,
            Self::Killed => 137,
        }
    }
}

/// Final structured summary emitted by [`ProcessLifecycle::run_shutdown`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Final exit reason.
    pub reason: ExitReason,
    /// Triggering signal, if any.
    pub signal: Option<SignalKind>,
    /// Total shutdown-triggering signals received.
    pub signal_count: u32,
    /// Total reload notifications received.
    pub reload_count: u32,
    /// Computed process exit code.
    pub exit_code: i32,
    /// True if the drain deadline elapsed.
    pub timed_out: bool,
    /// True if a second shutdown signal escalated drain to cancel.
    pub escalated: bool,
    /// Elapsed wall time of the shutdown sequence.
    pub elapsed: Duration,
    /// Configured drain deadline duration.
    pub limit: Duration,
    /// Tasks completed during graceful drain.
    pub completed_tasks: u64,
    /// Tasks cancelled after escalation or timeout.
    pub cancelled_tasks: u64,
    /// True if the storage flush hook succeeded.
    pub flush_storage_ok: bool,
    /// True if the recording flush hook succeeded.
    pub flush_recording_ok: bool,
}

/// Callbacks invoked during [`ProcessLifecycle::run_shutdown`].
pub struct ShutdownHooks<S, P, C, FS, FR> {
    /// Stops accepting new requests or connections.
    pub stop_accept: S,
    /// Returns `(remaining_tasks, completed_tasks)`.
    pub poll_tasks: P,
    /// Cancels remaining tasks and returns the count cancelled.
    pub cancel_tasks: C,
    /// Flushes durable storage; returns `true` on success.
    pub flush_storage: FS,
    /// Flushes recordings; returns `true` on success.
    pub flush_recording: FR,
}

#[derive(Debug, Default)]
struct LifecycleInner {
    hup_closes_console: bool,
    queue: VecDeque<SignalKind>,
    counts: [u32; 5],
    shutdown_count: u32,
    first_shutdown_signal: Option<SignalKind>,
    escalated: bool,
    phase: ShutdownPhase,
    final_reason: Option<ExitReason>,
    final_exit_code: Option<i32>,
    final_timed_out: bool,
    completed_tasks: u64,
    cancelled_tasks: u64,
}

/// Thread-safe deterministic lifecycle controller for VM, JIT, and host tests.
#[derive(Clone, Debug, Default)]
pub struct ProcessLifecycle {
    inner: Arc<(Mutex<LifecycleInner>, Condvar)>,
}

impl ProcessLifecycle {
    /// Create a fresh lifecycle controller in [`ShutdownPhase::Running`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Reinterpret [`SignalKind::Reload`] as [`SignalKind::ConsoleClose`] when enabled.
    pub fn set_hup_closes_console(&self, enabled: bool) {
        let mut st = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        st.hup_closes_console = enabled;
    }

    /// Deliver a typed signal (or reinterpret `Reload` as `ConsoleClose` when
    /// `hup_closes_console` is enabled).
    pub fn deliver(&self, raw: SignalKind) {
        let (mu, cv) = &*self.inner;
        let mut st = mu.lock().unwrap_or_else(|e| e.into_inner());
        let sig = if raw == SignalKind::Reload && st.hup_closes_console {
            SignalKind::ConsoleClose
        } else {
            raw
        };
        st.counts[sig as usize] = st.counts[sig as usize].saturating_add(1);
        st.queue.push_back(sig);
        if sig != SignalKind::Reload {
            let prev = st.shutdown_count;
            st.shutdown_count = prev.saturating_add(1);
            if st.first_shutdown_signal.is_none() {
                st.first_shutdown_signal = Some(sig);
            }
            if prev == 0 {
                if st.phase == ShutdownPhase::Running {
                    st.phase = ShutdownPhase::Draining;
                }
            } else {
                st.escalated = true;
                if (st.phase as u32) < (ShutdownPhase::Cancelling as u32) {
                    st.phase = ShutdownPhase::Cancelling;
                }
            }
        }
        cv.notify_all();
    }

    /// Pop the next unconsumed typed signal, if any.
    pub fn poll_signal(&self) -> Option<SignalKind> {
        let mut st = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        st.queue.pop_front()
    }

    /// Block until a signal arrives or `timeout` elapses.
    pub fn wait_signal(&self, timeout: Duration) -> Option<SignalKind> {
        let (mu, cv) = &*self.inner;
        let mut st = mu.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sig) = st.queue.pop_front() {
            return Some(sig);
        }
        if timeout.is_zero() {
            return None;
        }
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let next = match deadline {
                Some(dl) => {
                    let now = Instant::now();
                    if now >= dl {
                        return None;
                    }
                    cv.wait_timeout(st, dl - now)
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
                None => cv.wait(st).unwrap_or_else(|e| e.into_inner()),
            };
            st = next;
            if let Some(sig) = st.queue.pop_front() {
                return Some(sig);
            }
        }
    }

    /// Total deliveries recorded for `sig`.
    pub fn signal_count(&self, sig: SignalKind) -> u32 {
        let st = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        st.counts[sig as usize]
    }

    /// Total shutdown-triggering signals received (excludes reloads).
    pub fn shutdown_count(&self) -> u32 {
        let st = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        st.shutdown_count
    }

    /// True once at least one shutdown-triggering signal arrived.
    pub fn shutdown_requested(&self) -> bool {
        self.shutdown_count() > 0
    }

    /// True once a second shutdown signal escalated drain to cancel.
    pub fn is_escalated(&self) -> bool {
        let st = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        st.escalated
    }

    /// Current shutdown lifecycle phase.
    pub fn phase(&self) -> ShutdownPhase {
        let st = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        st.phase
    }

    /// Update the current shutdown lifecycle phase.
    pub fn set_phase(&self, phase: ShutdownPhase) {
        let mut st = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        st.phase = phase;
    }

    /// Compute the canonical [`ExitReason`] for the current signal state.
    pub fn exit_reason(&self, timed_out: bool) -> ExitReason {
        let st = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        exit_reason_from(st.first_shutdown_signal, st.escalated, timed_out)
    }

    /// Record final shutdown status and transition to [`ShutdownPhase::Stopped`].
    pub fn mark_stopped(
        &self,
        reason: ExitReason,
        exit_code: i32,
        timed_out: bool,
        completed_tasks: u64,
        cancelled_tasks: u64,
    ) {
        let mut st = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
        st.final_reason = Some(reason);
        st.final_exit_code = Some(exit_code);
        st.final_timed_out = timed_out;
        st.completed_tasks = completed_tasks;
        st.cancelled_tasks = cancelled_tasks;
        st.phase = ShutdownPhase::Stopped;
    }

    /// Run a bounded clean shutdown sequence matching `slime_lifecycle_run_shutdown`.
    pub fn run_shutdown<S, P, C, FS, FR>(
        &self,
        limit: Duration,
        graceful_zero: bool,
        mut hooks: ShutdownHooks<S, P, C, FS, FR>,
    ) -> ShutdownReport
    where
        S: FnMut(),
        P: FnMut() -> (u64, u64), // (remaining, completed)
        C: FnMut() -> u64,        // cancelled
        FS: FnMut() -> bool,
        FR: FnMut() -> bool,
    {
        let start = Instant::now();
        let deadline = start.checked_add(limit);
        self.set_phase(if self.is_escalated() {
            ShutdownPhase::Cancelling
        } else {
            ShutdownPhase::Draining
        });
        (hooks.stop_accept)();

        let mut completed;
        let mut cancelled = 0u64;
        let mut timed_out = false;

        loop {
            let (remaining, done) = (hooks.poll_tasks)();
            completed = done;
            if remaining == 0 {
                break;
            }
            let now = Instant::now();
            let expired = deadline.is_some_and(|dl| now >= dl);
            let escalated = self.is_escalated();
            if escalated || expired {
                if expired && !escalated {
                    timed_out = true;
                }
                self.set_phase(if timed_out {
                    ShutdownPhase::TimedOut
                } else {
                    ShutdownPhase::Cancelling
                });
                cancelled = (hooks.cancel_tasks)();
                let (_, done_after) = (hooks.poll_tasks)();
                completed = done_after;
                break;
            }
            let slice = match deadline {
                Some(dl) => (dl - now).min(Duration::from_millis(5)),
                None => Duration::from_millis(5),
            };
            let _ = self.wait_signal(slice);
        }

        self.set_phase(ShutdownPhase::Flushing);
        let flush_storage_ok = (hooks.flush_storage)();
        let elapsed = start.elapsed();

        let (first_sig, sig_count, reload_count, escalated) = {
            let st = self.inner.0.lock().unwrap_or_else(|e| e.into_inner());
            (
                st.first_shutdown_signal,
                st.shutdown_count,
                st.counts[SignalKind::Reload as usize],
                st.escalated,
            )
        };
        let reason = exit_reason_from(first_sig, escalated, timed_out);
        let exit_code = reason.exit_code(graceful_zero);
        self.mark_stopped(reason, exit_code, timed_out, completed, cancelled);
        let flush_recording_ok = (hooks.flush_recording)();

        ShutdownReport {
            reason,
            signal: first_sig.or_else(|| (reload_count > 0).then_some(SignalKind::Reload)),
            signal_count: sig_count,
            reload_count,
            exit_code,
            timed_out,
            escalated,
            elapsed,
            limit,
            completed_tasks: completed,
            cancelled_tasks: cancelled,
            flush_storage_ok,
            flush_recording_ok,
        }
    }
}

const fn exit_reason_from(
    first_shutdown_signal: Option<SignalKind>,
    escalated: bool,
    timed_out: bool,
) -> ExitReason {
    if timed_out {
        return ExitReason::ShutdownTimeout;
    }
    match (first_shutdown_signal, escalated) {
        (Some(SignalKind::Interrupt), false) => ExitReason::Interrupt,
        (Some(SignalKind::Interrupt), true) => ExitReason::InterruptTwice,
        (Some(SignalKind::Terminate), false) => ExitReason::Terminate,
        (Some(SignalKind::Terminate), true) => ExitReason::TerminateTwice,
        (Some(SignalKind::ConsoleClose), false) => ExitReason::ConsoleClose,
        (Some(SignalKind::ConsoleClose), true) => ExitReason::ConsoleCloseTwice,
        _ => ExitReason::Normal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reload_does_not_request_shutdown_or_escalate() {
        let lc = ProcessLifecycle::new();
        lc.deliver(SignalKind::Reload);
        lc.deliver(SignalKind::Reload);
        assert_eq!(lc.signal_count(SignalKind::Reload), 2);
        assert!(!lc.shutdown_requested());
        assert!(!lc.is_escalated());
        assert_eq!(lc.phase(), ShutdownPhase::Running);
        assert_eq!(lc.poll_signal(), Some(SignalKind::Reload));
        assert_eq!(lc.poll_signal(), Some(SignalKind::Reload));
        assert_eq!(lc.poll_signal(), None);
    }

    #[test]
    fn hup_closes_console_mode_maps_reload_to_console_close() {
        let lc = ProcessLifecycle::new();
        lc.set_hup_closes_console(true);
        lc.deliver(SignalKind::Reload);
        assert!(lc.shutdown_requested());
        assert_eq!(lc.poll_signal(), Some(SignalKind::ConsoleClose));
        assert_eq!(lc.exit_reason(false), ExitReason::ConsoleClose);
        assert_eq!(ExitReason::ConsoleClose.exit_code(false), 129);
        assert_eq!(ExitReason::ConsoleClose.exit_code(true), 0);
    }

    #[test]
    fn double_signal_escalates_and_preserves_nonzero_code() {
        let lc = ProcessLifecycle::new();
        lc.deliver(SignalKind::Terminate);
        assert_eq!(lc.phase(), ShutdownPhase::Draining);
        assert!(!lc.is_escalated());
        lc.deliver(SignalKind::Terminate);
        assert_eq!(lc.phase(), ShutdownPhase::Cancelling);
        assert!(lc.is_escalated());
        let r = lc.exit_reason(false);
        assert_eq!(r, ExitReason::TerminateTwice);
        assert_eq!(r.exit_code(true), 143);
        assert_eq!(r.as_str(), "terminate_twice");
    }

    #[test]
    fn shutdown_timeout_cancels_and_exits_124() {
        let lc = ProcessLifecycle::new();
        lc.deliver(SignalKind::Interrupt);
        let mut stopped = false;
        let mut cancelled = 0u64;
        let mut flushed_db = false;
        let mut flushed_rec = false;
        let rep = lc.run_shutdown(
            Duration::from_millis(20),
            true,
            ShutdownHooks {
                stop_accept: || stopped = true,
                poll_tasks: || (1, 3),
                cancel_tasks: || {
                    cancelled = 1;
                    1
                },
                flush_storage: || {
                    flushed_db = true;
                    true
                },
                flush_recording: || {
                    flushed_rec = true;
                    true
                },
            },
        );
        assert!(stopped && flushed_db && flushed_rec);
        assert_eq!(cancelled, 1);
        assert!(rep.timed_out);
        assert_eq!(rep.reason, ExitReason::ShutdownTimeout);
        assert_eq!(rep.exit_code, 124);
        assert_eq!(rep.completed_tasks, 3);
        assert_eq!(rep.cancelled_tasks, 1);
    }

    #[test]
    fn duration_max_does_not_panic() {
        let lc = ProcessLifecycle::new();
        let lc_tx = lc.clone();
        let tx = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            lc_tx.deliver(SignalKind::Terminate);
        });
        assert_eq!(lc.wait_signal(Duration::MAX), Some(SignalKind::Terminate));
        tx.join().expect("signal sender thread panicked");

        let mut polls = 0u64;
        let rep = lc.run_shutdown(
            Duration::MAX,
            true,
            ShutdownHooks {
                stop_accept: || {},
                poll_tasks: || {
                    polls += 1;
                    if polls == 1 {
                        lc.deliver(SignalKind::Terminate);
                        (1, 2)
                    } else {
                        (0, 2)
                    }
                },
                cancel_tasks: || 1,
                flush_storage: || true,
                flush_recording: || true,
            },
        );
        assert!(!rep.timed_out);
        assert!(rep.escalated);
        assert_eq!(rep.reason, ExitReason::TerminateTwice);
        assert_eq!(rep.exit_code, 143);
        assert_eq!(rep.cancelled_tasks, 1);
    }
}
