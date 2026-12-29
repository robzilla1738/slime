//! Readiness poller for Cranelift JIT Net waits.
//!
//! One daemon thread per JIT session polls host socket descriptors supplied by
//! the real-OS capability provider and wakes parked fibers through the task
//! pool's wake callback. Opaque providers (memory, recorded, scripted tests)
//! return no poll plan and keep the existing timer probe path.
#![allow(unsafe_code)]

use std::collections::HashMap;
use std::io;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use slime_tasks::sync::WakeFn;
use slime_tasks::{monotonic_now_ns, TaskId};

const POLLIN: i16 = 0x001;
const POLLOUT: i16 = 0x004;

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

extern "C" {
    #[link_name = "poll"]
    fn sys_poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
    #[link_name = "read"]
    fn sys_read(fd: i32, buf: *mut std::ffi::c_void, len: usize) -> isize;
    #[link_name = "write"]
    fn sys_write(fd: i32, buf: *const std::ffi::c_void, len: usize) -> isize;
}

/// Result of parking on a host poll set. `Ready` carries the plan tags whose
/// descriptors poll reported, so callers can probe only those streams instead
/// of rescanning every idle connection.
#[derive(Debug)]
pub(crate) enum WaitOutcome {
    Ready(Vec<u64>),
    TimedOut,
    Cancelled,
    Woken,
}

struct WaitReg {
    task: Option<TaskId>,
    fds: Vec<(u64, i32, u8)>,
    deadline_ns: u64,
    result: Mutex<Option<WaitOutcome>>,
    ready: Condvar,
}

impl WaitReg {
    fn take_result(&self) -> Option<WaitOutcome> {
        self.result.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

struct PollerState {
    waiters: HashMap<u64, Arc<WaitReg>>,
    next_id: u64,
    stop: bool,
}

struct PollerShared {
    state: Mutex<PollerState>,
    _wake_rd: UnixStream,
    _wake_wr: UnixStream,
    wake_rd_fd: i32,
    wake_wr_fd: i32,
    wake_fn: WakeFn,
    closed: AtomicBool,
}

impl PollerShared {
    fn signal(&self) {
        let byte = 1u8;
        // SAFETY: wake_wr_fd is an owned non-blocking UnixStream descriptor.
        unsafe {
            let _ = sys_write(
                self.wake_wr_fd,
                (&byte as *const u8).cast::<std::ffi::c_void>(),
                1,
            );
        }
    }

    fn drain(&self) {
        let mut buf = [0u8; 128];
        loop {
            // SAFETY: wake_rd_fd is an owned non-blocking UnixStream descriptor.
            let n = unsafe {
                sys_read(
                    self.wake_rd_fd,
                    buf.as_mut_ptr().cast::<std::ffi::c_void>(),
                    buf.len(),
                )
            };
            if n <= 0 {
                break;
            }
        }
    }
}

/// A blocking waiter registered with the poller. Clones may be kept by a
/// notification source and woken with [`WaitHandle::wake`].
#[derive(Clone)]
pub(crate) struct WaitHandle {
    shared: Arc<PollerShared>,
    id: u64,
    reg: Arc<WaitReg>,
}

impl WaitHandle {
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Finish this waiter as externally woken. A no-op if poll readiness or the
    /// deadline already finished and removed it.
    pub(crate) fn wake(&self) {
        let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(reg) = st.waiters.remove(&self.id) else {
            return;
        };
        let mut slot = reg.result.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(WaitOutcome::Woken);
            reg.ready.notify_all();
        }
    }

    pub(crate) fn wait(&self) -> WaitOutcome {
        let mut slot = self.reg.result.lock().unwrap_or_else(|e| e.into_inner());
        while slot.is_none() {
            slot = self.reg.ready.wait(slot).unwrap_or_else(|e| e.into_inner());
        }
        slot.take().unwrap_or(WaitOutcome::Woken)
    }
}

/// Poller thread and registration registry owned by a JIT sync state.
pub(crate) struct NetPoller {
    shared: Arc<PollerShared>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl NetPoller {
    /// Start the poller daemon. Returns `None` when no wake pairs or thread can be created.
    pub(crate) fn new(wake_fn: WakeFn) -> Option<Self> {
        let (wake_rd, wake_wr) = UnixStream::pair().ok()?;
        wake_rd.set_nonblocking(true).ok()?;
        wake_wr.set_nonblocking(true).ok()?;
        let wake_rd_fd = wake_rd.as_raw_fd();
        let wake_wr_fd = wake_wr.as_raw_fd();
        let shared = Arc::new(PollerShared {
            state: Mutex::new(PollerState {
                waiters: HashMap::new(),
                next_id: 0,
                stop: false,
            }),
            _wake_rd: wake_rd,
            _wake_wr: wake_wr,
            wake_rd_fd,
            wake_wr_fd,
            wake_fn,
            closed: AtomicBool::new(false),
        });
        let thread_shared = Arc::clone(&shared);
        let join = std::thread::Builder::new()
            .name("slime-jit-net".into())
            .spawn(move || poller_main(&thread_shared))
            .ok()?;
        Some(Self { shared, join: Mutex::new(Some(join)) })
    }

    fn insert_waiter(
        &self,
        fds: Vec<(u64, i32, u8)>,
        deadline_ns: u64,
        task: Option<TaskId>,
    ) -> (u64, Arc<WaitReg>) {
        let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        st.next_id = st.next_id.wrapping_add(1);
        if st.next_id == 0 {
            st.next_id = 1;
        }
        let id = st.next_id;
        let reg = Arc::new(WaitReg {
            task,
            fds,
            deadline_ns,
            result: Mutex::new(None),
            ready: Condvar::new(),
        });
        st.waiters.insert(id, Arc::clone(&reg));
        (id, reg)
    }

    /// Park the current fiber until one descriptor in `fds` is ready, the
    /// deadline expires, cancellation fires, or an external wake arrives.
    /// `fds` entries are `(tag, fd, events)` with bit 1 read and bit 2 write.
    pub(crate) fn wait(
        &self,
        fds: Vec<(u64, i32, u8)>,
        deadline_ns: u64,
        task: TaskId,
        cancelled: impl Fn() -> bool,
        yield_fiber: impl Fn(),
    ) -> WaitOutcome {
        let (id, reg) = self.insert_waiter(fds, deadline_ns, Some(task));
        self.shared.signal();
        if cancelled() {
            self.unregister(id);
            return WaitOutcome::Cancelled;
        }
        if let Some(out) = reg.take_result() {
            return out;
        }
        yield_fiber();
        if cancelled() {
            self.unregister(id);
            return WaitOutcome::Cancelled;
        }
        if let Some(out) = reg.take_result() {
            return out;
        }
        self.unregister(id);
        WaitOutcome::Woken
    }

    /// Register a blocking (non-fiber) waiter. The caller may attach the
    /// returned handle to an external notification source before waiting.
    pub(crate) fn start_blocking(
        &self,
        fds: Vec<(u64, i32, u8)>,
        deadline_ns: u64,
    ) -> WaitHandle {
        let (id, reg) = self.insert_waiter(fds, deadline_ns, None);
        self.shared.signal();
        WaitHandle { shared: Arc::clone(&self.shared), id, reg }
    }

    /// Block the calling OS thread until readiness or deadline. Used by
    /// JIT programs that call Net.wait outside a spawned task.
    pub(crate) fn wait_blocking(
        &self,
        fds: Vec<(u64, i32, u8)>,
        deadline_ns: u64,
    ) -> WaitOutcome {
        self.start_blocking(fds, deadline_ns).wait()
    }

    fn unregister(&self, id: u64) {
        let removed = {
            let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            st.waiters.remove(&id).is_some()
        };
        if removed {
            self.shared.signal();
        }
    }
}

impl Drop for NetPoller {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        {
            let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            st.stop = true;
        }
        self.shared.signal();
        if let Some(join) = self.join.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = join.join();
        }
    }
}

fn finish_waiter(
    state: &mut PollerState,
    id: u64,
    outcome: WaitOutcome,
    wakes: &mut Vec<TaskId>,
) {
    if let Some(reg) = state.waiters.remove(&id) {
        let mut slot = reg.result.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(outcome);
            reg.ready.notify_all();
            if let Some(task) = reg.task {
                wakes.push(task);
            }
        }
    }
}

fn poller_main(shared: &Arc<PollerShared>) {
    loop {
        let (mut pfds, owners, timeout_ms) = {
            let state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.stop {
                return;
            }
            let mut pfds = Vec::with_capacity(1 + state.waiters.values().map(|w| w.fds.len()).sum::<usize>());
            pfds.push(PollFd { fd: shared.wake_rd_fd, events: POLLIN, revents: 0 });
            let mut owners: Vec<(u64, u64)> = Vec::new();
            let mut deadline = u64::MAX;
            for (&id, reg) in &state.waiters {
                if reg.deadline_ns < deadline {
                    deadline = reg.deadline_ns;
                }
                for &(tag, fd, events) in &reg.fds {
                    if fd < 0 {
                        continue;
                    }
                    let mut pe = 0i16;
                    if events & 1 != 0 {
                        pe |= POLLIN;
                    }
                    if events & 2 != 0 {
                        pe |= POLLOUT;
                    }
                    if pe == 0 {
                        continue;
                    }
                    pfds.push(PollFd { fd, events: pe, revents: 0 });
                    owners.push((id, tag));
                }
            }
            let timeout_ms = if deadline == u64::MAX {
                -1
            } else {
                let now = monotonic_now_ns();
                if deadline <= now {
                    0
                } else {
                    let ms = (deadline - now).saturating_add(999_999) / 1_000_000;
                    ms.min(i32::MAX as u64) as i32
                }
            };
            (pfds, owners, timeout_ms)
        };
        // SAFETY: pfds is a valid mutable array of C pollfd records for the call.
        let rc = unsafe { sys_poll(pfds.as_mut_ptr(), pfds.len() as u64, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        }
        let mut wakes: Vec<TaskId> = Vec::new();
        {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.stop || shared.closed.load(Ordering::Acquire) {
                return;
            }
            if pfds[0].revents & POLLIN != 0 {
                shared.drain();
            }
            let mut ready: HashMap<u64, Vec<u64>> = HashMap::new();
            for (index, &(id, tag)) in owners.iter().enumerate() {
                if pfds[index + 1].revents != 0 && state.waiters.contains_key(&id) {
                    ready.entry(id).or_default().push(tag);
                }
            }
            for (id, tags) in ready {
                finish_waiter(&mut state, id, WaitOutcome::Ready(tags), &mut wakes);
            }
            let now = monotonic_now_ns();
            let expired: Vec<u64> = state
                .waiters
                .iter()
                .filter(|(_, reg)| reg.deadline_ns != u64::MAX && reg.deadline_ns <= now)
                .map(|(&id, _)| id)
                .collect();
            for id in expired {
                finish_waiter(&mut state, id, WaitOutcome::TimedOut, &mut wakes);
            }
        }
        for task in wakes {
            (shared.wake_fn)(task);
        }
    }
}
