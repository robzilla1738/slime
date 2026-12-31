//! High-level structured task composition built cleanly on [`TaskScope`], [`Chan`],
//! and [`SelectNotify`] with zero `unsafe` and zero detached tasks.
//!
//! Provides:
//! - typed scoped results ([`ScopedHandle`], [`spawn_result`], [`join_results`]),
//! - cancellable races ([`race_tasks`], [`race_in_scope`]),
//! - non-busy-waiting multi-channel [`select_recv`] and heterogeneous [`SelectSet`],
//! - bounded scoped parallel map ([`par_map_scoped`]),
//! - deadline-bounded child scopes ([`run_with_deadline`]),
//! - backpressured pipelines ([`spawn_producer`], [`pipe_stage`], [`drain_sink`]),
//! - structured single-owner actors ([`ActorHandle`], [`spawn_actor`]).

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::frame::{TaskError, TaskFrame, TaskId, TaskPoll, TaskPriority};
use crate::scheduler::{TaskPool, TaskScope};
use crate::sync::{
    monotonic_now_ns, Chan, RecvState, RecvWaitState, SelectNotify, SendWaitOutcome, SendWaitState,
};

static NEXT_SELECT_TOKEN: AtomicU64 = AtomicU64::new(1);
static NEXT_SELECT_START: AtomicUsize = AtomicUsize::new(0);

/// Allocate a process-unique waiter token for [`Chan::attach_select_waiter`].
pub fn next_select_token() -> u64 {
    NEXT_SELECT_TOKEN.fetch_add(1, Ordering::Relaxed)
}

/// Typed result slot returned by [`spawn_result`] for a task confined to a [`TaskScope`].
pub struct ScopedHandle<T> {
    id: TaskId,
    slot: Arc<Mutex<Option<Result<T, TaskError>>>>,
}

impl<T> ScopedHandle<T> {
    /// Identifier of the spawned child task.
    pub fn task_id(&self) -> TaskId {
        self.id
    }

    /// True once the task has written its final value or cancellation outcome.
    pub fn is_ready(&self) -> bool {
        self.slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Consume the recorded outcome after the owning scope has joined.
    pub fn take(self) -> Result<T, TaskError> {
        self.slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or(Err(TaskError::Cancelled))
    }
}

/// Spawn a task that produces a typed result `T` inside `scope` at `Normal` priority.
///
/// The task is guaranteed to finish before `scope` exits; cancellation delivers
/// `Err(TaskError::Cancelled)` after all registered `@on_cancel` handlers unwind.
pub fn spawn_result<T, F>(scope: &TaskScope, body: F) -> ScopedHandle<T>
where
    T: Send + 'static,
    F: FnOnce(&mut TaskFrame) -> Result<T, TaskError> + Send + 'static,
{
    spawn_result_with_priority(scope, TaskPriority::Normal, body)
}

/// Spawn a task returning `T` at an explicit [`TaskPriority`].
pub fn spawn_result_with_priority<T, F>(
    scope: &TaskScope,
    priority: TaskPriority,
    body: F,
) -> ScopedHandle<T>
where
    T: Send + 'static,
    F: FnOnce(&mut TaskFrame) -> Result<T, TaskError> + Send + 'static,
{
    let slot = Arc::new(Mutex::new(None));
    let slot_w = Arc::clone(&slot);
    let slot_cancel = Arc::clone(&slot);
    let mut body = Some(body);
    let id = scope.spawn_with_priority(
        0,
        priority,
        move |frame| {
            frame.register_on_cancel(
                u32::MAX,
                "scoped_result",
                Box::new(move |_| {
                    let mut g = slot_cancel.lock().unwrap_or_else(|e| e.into_inner());
                    if g.is_none() {
                        *g = Some(Err(TaskError::Cancelled));
                    }
                }),
            );
        },
        Box::new(move |frame| {
            if frame.cancelled {
                let mut g = slot_w.lock().unwrap_or_else(|e| e.into_inner());
                if g.is_none() {
                    *g = Some(Err(TaskError::Cancelled));
                }
                return TaskPoll::Cancelled;
            }
            let Some(f) = body.take() else {
                return TaskPoll::Completed;
            };
            match f(frame) {
                Ok(v) => {
                    *slot_w.lock().unwrap_or_else(|e| e.into_inner()) = Some(Ok(v));
                    frame.disarm_on_cancel(u32::MAX);
                    TaskPoll::Completed
                }
                Err(TaskError::Cancelled) => {
                    *slot_w.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Err(TaskError::Cancelled));
                    TaskPoll::Cancelled
                }
                Err(TaskError::Trapped(t)) => {
                    let msg = t.message.clone();
                    *slot_w.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Err(TaskError::Trapped(t)));
                    TaskPoll::Trapped(msg)
                }
                Err(err) => {
                    let msg = err.to_string();
                    *slot_w.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(err));
                    TaskPoll::Trapped(msg)
                }
            }
        }),
    );
    ScopedHandle { id, slot }
}

/// Join `scope` and collect every typed handle in spawn order.
///
/// Propagates the scope's deterministic trap/timeout error if joining fails.
pub fn join_results<T>(
    scope: &mut TaskScope,
    handles: Vec<ScopedHandle<T>>,
) -> Result<Vec<Result<T, TaskError>>, TaskError> {
    scope.join_all()?;
    Ok(handles.into_iter().map(ScopedHandle::take).collect())
}

/// Step callback for one branch of [`race_tasks`] / [`race_in_scope`].
///
/// Return `Ok(Some(value))` to win the race, `Ok(None)` to park (`Pending`),
/// `Err(TaskError::Cancelled)` to acknowledge cancellation, or another error to trap.
pub type RaceStep<T> = Box<dyn FnMut(&mut TaskFrame) -> RacePoll<T> + Send>;

/// Outcome of polling one branch in a cancellable race.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RacePoll<T> {
    /// Branch finished and proposes `T` as the race winner.
    Ready(T),
    /// Branch voluntarily yields without parking.
    Yielded,
    /// Branch parked waiting for a wake or cancellation.
    Pending,
    /// Branch observed cancellation and finished cleanup.
    Cancelled,
    /// Branch trapped with `message`, cancelling all siblings.
    Trapped(String),
}

/// One branch supplied to [`race_tasks`] or [`race_in_scope`].
pub struct RaceBranch<T> {
    /// Frame buffer bytes reserved for this branch.
    pub frame_bytes: usize,
    /// Setup hook (register `@on_cancel` handlers, call sites, or initial state).
    pub setup: Box<dyn FnOnce(&mut TaskFrame) + Send>,
    /// Resumable step function.
    pub step: RaceStep<T>,
}

impl<T> RaceBranch<T> {
    /// Construct a branch with zero extra frame bytes and no custom setup.
    pub fn new(step: impl FnMut(&mut TaskFrame) -> RacePoll<T> + Send + 'static) -> Self {
        Self {
            frame_bytes: 0,
            setup: Box::new(|_| {}),
            step: Box::new(step),
        }
    }

    /// Construct a branch with explicit frame bytes and setup hook (e.g. `@on_cancel`).
    pub fn with_setup(
        frame_bytes: usize,
        setup: impl FnOnce(&mut TaskFrame) + Send + 'static,
        step: impl FnMut(&mut TaskFrame) -> RacePoll<T> + Send + 'static,
    ) -> Self {
        Self {
            frame_bytes,
            setup: Box::new(setup),
            step: Box::new(step),
        }
    }
}

/// Run `branches` concurrently inside a fresh root scope; the first winner cancels all losers.
///
/// Always joins every losing branch (running `@on_cancel` handlers in reverse acquisition
/// order) before returning.
pub fn race_tasks<T: Send + 'static>(
    pool: &TaskPool,
    deadline_ns: Option<u64>,
    branches: Vec<RaceBranch<T>>,
) -> Result<(usize, T), TaskError> {
    let scope = pool.scope();
    race_in_scope(&scope, deadline_ns, branches)
}

/// Run `branches` inside a child scope of `parent`; cancelling `parent` cancels the race.
pub fn race_in_scope<T: Send + 'static>(
    parent: &TaskScope,
    deadline_ns: Option<u64>,
    branches: Vec<RaceBranch<T>>,
) -> Result<(usize, T), TaskError> {
    if branches.is_empty() {
        return Err(TaskError::InvalidConfig("race requires at least one branch"));
    }
    let mut scope = parent.child_scope();
    if let Some(dl) = deadline_ns {
        scope.set_deadline(dl);
    }
    let winner: Arc<Mutex<Option<(usize, T)>>> = Arc::new(Mutex::new(None));
    let won = Arc::new(AtomicBool::new(false));
    let cancel_all = scope.cancel_callback();

    for (idx, branch) in branches.into_iter().enumerate() {
        let winner = Arc::clone(&winner);
        let won = Arc::clone(&won);
        let cancel_all = Arc::clone(&cancel_all);
        let mut step = branch.step;
        let setup = branch.setup;
        scope.spawn(
            branch.frame_bytes,
            move |frame| setup(frame),
            Box::new(move |frame| match step(frame) {
                RacePoll::Ready(val) => {
                    let mut g = winner.lock().unwrap_or_else(|e| e.into_inner());
                    if g.is_none() {
                        *g = Some((idx, val));
                        won.store(true, Ordering::Release);
                        drop(g);
                        cancel_all();
                        TaskPoll::Completed
                    } else {
                        TaskPoll::Cancelled
                    }
                }
                RacePoll::Yielded => {
                    if frame.cancelled || won.load(Ordering::Acquire) {
                        TaskPoll::Cancelled
                    } else {
                        TaskPoll::Yielded
                    }
                }
                RacePoll::Pending => {
                    if frame.cancelled || won.load(Ordering::Acquire) {
                        TaskPoll::Cancelled
                    } else {
                        TaskPoll::Pending
                    }
                }
                RacePoll::Cancelled => TaskPoll::Cancelled,
                RacePoll::Trapped(msg) => {
                    if won.load(Ordering::Acquire) {
                        TaskPoll::Cancelled
                    } else {
                        TaskPoll::Trapped(msg)
                    }
                }
            }),
        );
    }

    let join_res = scope.join_all();
    let committed = winner.lock().unwrap_or_else(|e| e.into_inner()).take();
    match (committed, join_res) {
        (Some(win), Ok(())) | (Some(win), Err(TaskError::TimedOut)) => Ok(win),
        (_, Err(err)) => Err(err),
        (None, Ok(())) => Err(TaskError::Cancelled),
    }
}

/// Result of waiting across multiple channels in [`select_recv`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectOutcome<T> {
    /// Channel at `index` yielded `item`.
    Ready(usize, T),
    /// Every supplied channel is closed and drained.
    AllClosed,
    /// Monotonic deadline expired before any channel became ready.
    TimedOut,
    /// External cancellation token was observed.
    Cancelled,
}

/// Cancellation token that wakes untimed parked [`select_recv_cancellable`] and
/// [`SelectSet::wait_cancellable`] waiters immediately without polling.
#[derive(Default)]
pub struct SelectCancelToken {
    cancelled: AtomicBool,
    waiters: Mutex<Vec<(u64, Arc<SelectNotify>)>>,
}

impl SelectCancelToken {
    /// Create an uncancelled token.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// True once [`Self::cancel`] has been called.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Mark cancelled and immediately wake all attached `select` waiters.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let waiters: Vec<Arc<SelectNotify>> = {
            let mut g = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
            g.drain(..).map(|(_, n)| n).collect()
        };
        for n in waiters {
            n.notify();
        }
    }

    fn attach(&self, token: u64, notify: Arc<SelectNotify>) {
        // Hold `waiters` while checking `cancelled` so a concurrent `cancel()` either
        // drains and notifies this waiter, or has already set `cancelled` before return.
        let mut g = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancelled.load(Ordering::Acquire) {
            drop(g);
            notify.notify();
            return;
        }
        if let Some(entry) = g.iter_mut().find(|(t, _)| *t == token) {
            entry.1 = notify;
        } else {
            g.push((token, notify));
        }
    }

    fn detach(&self, token: u64) {
        let mut g = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|(t, _)| *t != token);
    }
}

struct SelectGuard<'a, T: Send + 'static> {
    chans: &'a [Arc<Chan<T>>],
    cancel_tok: Option<&'a SelectCancelToken>,
    token: u64,
}

impl<T: Send + 'static> Drop for SelectGuard<'_, T> {
    fn drop(&mut self) {
        if let Some(tok) = self.cancel_tok {
            tok.detach(self.token);
        }
        for ch in self.chans {
            ch.detach_select_waiter(self.token);
        }
    }
}

/// Wait without busy-polling until any channel in `chans` yields an item,
/// all channels close, `cancel` is set, or `deadline_ns` expires.
///
/// Ties are rotated across calls in deterministic round-robin order so no ready channel starves.
pub fn select_recv<T: Send + 'static>(
    chans: &[Arc<Chan<T>>],
    deadline_ns: Option<u64>,
    cancel: Option<&AtomicBool>,
) -> SelectOutcome<T> {
    select_recv_inner(chans, deadline_ns, cancel, None)
}

/// Like [`select_recv`], except calling [`SelectCancelToken::cancel`] immediately wakes
/// the parked waiter even when `deadline_ns` is `None`.
pub fn select_recv_cancellable<T: Send + 'static>(
    chans: &[Arc<Chan<T>>],
    deadline_ns: Option<u64>,
    cancel: &SelectCancelToken,
) -> SelectOutcome<T> {
    select_recv_inner(chans, deadline_ns, None, Some(cancel))
}

fn select_recv_inner<T: Send + 'static>(
    chans: &[Arc<Chan<T>>],
    deadline_ns: Option<u64>,
    cancel_flag: Option<&AtomicBool>,
    cancel_tok: Option<&SelectCancelToken>,
) -> SelectOutcome<T> {
    if chans.is_empty() {
        return SelectOutcome::AllClosed;
    }
    let token = next_select_token();
    let start = NEXT_SELECT_START.fetch_add(1, Ordering::Relaxed) % chans.len();
    let notify = SelectNotify::new();
    let _guard = SelectGuard { chans, cancel_tok, token };
    for ch in chans {
        ch.attach_select_waiter(token, Arc::clone(&notify));
    }
    if let Some(tok) = cancel_tok {
        tok.attach(token, Arc::clone(&notify));
    }

    loop {
        let seen = notify.version();
        let mut open = 0usize;
        for off in 0..chans.len() {
            let idx = (start + off) % chans.len();
            match chans[idx].recv_state() {
                RecvState::Item(v) => return SelectOutcome::Ready(idx, v),
                RecvState::Empty => open += 1,
                RecvState::Closed => {}
            }
        }
        if open == 0 {
            return SelectOutcome::AllClosed;
        }
        if cancel_flag.is_some_and(|c| c.load(Ordering::Acquire))
            || cancel_tok.is_some_and(SelectCancelToken::is_cancelled)
        {
            return SelectOutcome::Cancelled;
        }
        if deadline_ns.is_some_and(|dl| monotonic_now_ns() >= dl) {
            return SelectOutcome::TimedOut;
        }
        if notify.wait_since(seen, deadline_ns) {
            // Re-probe once on timeout so an item arriving right at the deadline is not missed.
            for off in 0..chans.len() {
                let idx = (start + off) % chans.len();
                if let RecvState::Item(v) = chans[idx].recv_state() {
                    return SelectOutcome::Ready(idx, v);
                }
            }
            return SelectOutcome::TimedOut;
        }
    }
}

/// Heterogeneous multi-channel selector avoiding macros and busy-polling.
#[derive(Default)]
pub struct SelectSet<'a> {
    arms: Vec<SelectArm<'a>>,
}

struct SelectArm<'a> {
    probe: Box<dyn FnMut() -> SelectProbe + 'a>,
    attach: Box<dyn FnOnce(u64, Arc<SelectNotify>) + 'a>,
    detach: Box<dyn FnOnce(u64) + 'a>,
}

enum SelectProbe {
    Ready,
    Empty,
    Closed,
}

/// Outcome of [`SelectSet::wait`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectResult {
    /// Arm at the given index fired and ran its handler.
    Ready(usize),
    /// Every registered arm's channel is closed and drained.
    AllClosed,
    /// Deadline expired before any arm became ready.
    TimedOut,
    /// Cancellation token fired before any arm became ready.
    Cancelled,
}

impl<'a> SelectSet<'a> {
    /// Create an empty selector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a receive arm calling `on_item` if `ch` delivers an item.
    pub fn on_recv<T: Send + 'static>(
        mut self,
        ch: &'a Arc<Chan<T>>,
        mut on_item: impl FnMut(T) + 'a,
    ) -> Self {
        let ch_attach = Arc::clone(ch);
        let ch_detach = Arc::clone(ch);
        self.arms.push(SelectArm {
            probe: Box::new(move || match ch.recv_state() {
                RecvState::Item(v) => {
                    on_item(v);
                    SelectProbe::Ready
                }
                RecvState::Empty => SelectProbe::Empty,
                RecvState::Closed => SelectProbe::Closed,
            }),
            attach: Box::new(move |tok, n| ch_attach.attach_select_waiter(tok, n)),
            detach: Box::new(move |tok| ch_detach.detach_select_waiter(tok)),
        });
        self
    }

    /// Wait until one arm fires, all channels close, `cancel` toggles, or `deadline_ns` passes.
    pub fn wait(
        self,
        deadline_ns: Option<u64>,
        cancel: Option<&AtomicBool>,
    ) -> SelectResult {
        self.wait_inner(deadline_ns, cancel, None)
    }

    /// Like [`Self::wait`], except calling [`SelectCancelToken::cancel`] immediately wakes
    /// the parked waiter even when `deadline_ns` is `None`.
    pub fn wait_cancellable(
        self,
        deadline_ns: Option<u64>,
        cancel: &SelectCancelToken,
    ) -> SelectResult {
        self.wait_inner(deadline_ns, None, Some(cancel))
    }

    fn wait_inner(
        mut self,
        deadline_ns: Option<u64>,
        cancel_flag: Option<&AtomicBool>,
        cancel_tok: Option<&SelectCancelToken>,
    ) -> SelectResult {
        if self.arms.is_empty() {
            return SelectResult::AllClosed;
        }
        let token = next_select_token();
        let start = NEXT_SELECT_START.fetch_add(1, Ordering::Relaxed) % self.arms.len();
        let notify = SelectNotify::new();
        struct DetachAll<'a> {
            detachers: Vec<Box<dyn FnOnce(u64) + 'a>>,
            cancel_tok: Option<&'a SelectCancelToken>,
            token: u64,
        }
        impl Drop for DetachAll<'_> {
            fn drop(&mut self) {
                if let Some(tok) = self.cancel_tok {
                    tok.detach(self.token);
                }
                for d in self.detachers.drain(..) {
                    d(self.token);
                }
            }
        }
        let mut guard = DetachAll {
            detachers: Vec::with_capacity(self.arms.len()),
            cancel_tok,
            token,
        };
        let mut probes = Vec::with_capacity(self.arms.len());
        for arm in self.arms.drain(..) {
            (arm.attach)(token, Arc::clone(&notify));
            guard.detachers.push(arm.detach);
            probes.push(arm.probe);
        }
        if let Some(tok) = cancel_tok {
            tok.attach(token, Arc::clone(&notify));
        }

        loop {
            let seen = notify.version();
            let mut open = 0usize;
            for off in 0..probes.len() {
                let idx = (start + off) % probes.len();
                match (probes[idx])() {
                    SelectProbe::Ready => return SelectResult::Ready(idx),
                    SelectProbe::Empty => open += 1,
                    SelectProbe::Closed => {}
                }
            }
            if open == 0 {
                return SelectResult::AllClosed;
            }
            if cancel_flag.is_some_and(|c| c.load(Ordering::Acquire))
                || cancel_tok.is_some_and(SelectCancelToken::is_cancelled)
            {
                return SelectResult::Cancelled;
            }
            if deadline_ns.is_some_and(|dl| monotonic_now_ns() >= dl) {
                return SelectResult::TimedOut;
            }
            if notify.wait_since(seen, deadline_ns) {
                for off in 0..probes.len() {
                    let idx = (start + off) % probes.len();
                    if matches!((probes[idx])(), SelectProbe::Ready) {
                        return SelectResult::Ready(idx);
                    }
                }
                return SelectResult::TimedOut;
            }
        }
    }
}

/// Execute `body` inside a deadline-bounded child scope, guaranteeing all descendants finish.
pub fn run_with_deadline<R>(
    parent: &TaskScope,
    deadline_ns: u64,
    body: impl FnOnce(&mut TaskScope) -> Result<R, TaskError>,
) -> Result<R, TaskError> {
    let mut scope = parent.child_scope();
    scope.set_deadline(deadline_ns);
    let body_res = body(&mut scope);
    if body_res.is_err() {
        scope.cancel_all();
    }
    let join_res = scope.join_all();
    match (body_res, join_res) {
        (_, Err(err @ TaskError::Trapped(_))) => Err(err),
        (Err(err), _) => Err(err),
        (_, Err(err)) => Err(err),
        (Ok(val), Ok(())) => Ok(val),
    }
}

/// Map `items` using at most `max_in_flight` concurrent tasks in a child scope.
///
/// Preserves input order, cancels remaining tasks immediately on first error or deadline,
/// and guarantees zero leaked tasks after return.
pub fn par_map_scoped<T, R, F>(
    parent: &TaskScope,
    max_in_flight: usize,
    deadline_ns: Option<u64>,
    items: Vec<T>,
    map_item: F,
) -> Result<Vec<R>, TaskError>
where
    T: Send + 'static,
    R: Send + 'static,
    F: Fn(usize, T, &mut TaskFrame) -> Result<R, TaskError> + Send + Sync + 'static,
{
    if max_in_flight == 0 {
        return Err(TaskError::InvalidConfig("par_map_scoped max_in_flight must be >= 1"));
    }
    let total = items.len();
    if total == 0 {
        return Ok(Vec::new());
    }
    let mut scope = parent.child_scope();
    if let Some(dl) = deadline_ns {
        scope.set_deadline(dl);
    }
    let results: Arc<Mutex<Vec<Option<R>>>> =
        Arc::new(Mutex::new((0..total).map(|_| None).collect()));
    let first_err: Arc<Mutex<Option<TaskError>>> = Arc::new(Mutex::new(None));
    let gate: Arc<(Mutex<usize>, Condvar)> = Arc::new((Mutex::new(0), Condvar::new()));
    let shared_fn = Arc::new(map_item);
    let cancel_all = scope.cancel_callback();
    let deterministic = scope.is_deterministic();

    let mut aborted = false;
    for (idx, item) in items.into_iter().enumerate() {
        // Wait for a rolling admission slot before spawning the next item.
        loop {
            if scope.is_cancelled() || first_err.lock().unwrap_or_else(|e| e.into_inner()).is_some()
            {
                aborted = true;
                break;
            }
            let mut active = gate.0.lock().unwrap_or_else(|e| e.into_inner());
            if *active < max_in_flight {
                *active += 1;
                break;
            }
            if deterministic {
                drop(active);
                if !scope.step_one_deterministic() {
                    aborted = true;
                    break;
                }
            } else {
                drop(gate.1.wait(active).unwrap_or_else(|e| e.into_inner()));
            }
        }
        if aborted {
            break;
        }
        let mut item = Some(item);
        let results = Arc::clone(&results);
        let first_err = Arc::clone(&first_err);
        let gate_done = Arc::clone(&gate);
        let gate_cancel = Arc::clone(&gate);
        let shared_fn = Arc::clone(&shared_fn);
        let cancel_all = Arc::clone(&cancel_all);
        let slot_released = Arc::new(AtomicBool::new(false));
        let rel_done = Arc::clone(&slot_released);
        let rel_cancel = Arc::clone(&slot_released);
        let release = move |flag: &AtomicBool, gate: &(Mutex<usize>, Condvar)| {
            if !flag.swap(true, Ordering::AcqRel) {
                let mut active = gate.0.lock().unwrap_or_else(|e| e.into_inner());
                *active = active.saturating_sub(1);
                gate.1.notify_all();
            }
        };
        scope.spawn(
            0,
            move |frame| {
                frame.register_on_cancel(
                    u32::MAX,
                    "par_map_slot",
                    Box::new(move |_| {
                        release(&rel_cancel, &gate_cancel);
                    }),
                );
            },
            Box::new(move |frame| {
                if frame.cancelled {
                    release(&rel_done, &gate_done);
                    return TaskPoll::Cancelled;
                }
                let Some(val) = item.take() else {
                    release(&rel_done, &gate_done);
                    return TaskPoll::Completed;
                };
                let outcome = shared_fn(idx, val, frame);
                match outcome {
                    Ok(out) => {
                        results.lock().unwrap_or_else(|e| e.into_inner())[idx] = Some(out);
                        frame.disarm_on_cancel(u32::MAX);
                        release(&rel_done, &gate_done);
                        TaskPoll::Completed
                    }
                    Err(TaskError::Cancelled) => {
                        cancel_all();
                        release(&rel_done, &gate_done);
                        TaskPoll::Cancelled
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        {
                            let mut e = first_err.lock().unwrap_or_else(|e| e.into_inner());
                            if e.is_none() {
                                *e = Some(err);
                            }
                        }
                        cancel_all();
                        frame.disarm_on_cancel(u32::MAX);
                        release(&rel_done, &gate_done);
                        TaskPoll::Trapped(msg)
                    }
                }
            }),
        );
    }

    let join_res = scope.join_all();
    // Trap or recorded error always wins over timeout/cancellation.
    if let Some(err) = first_err.lock().unwrap_or_else(|e| e.into_inner()).take() {
        return Err(err);
    }
    join_res?;
    let mut slots = results.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::with_capacity(total);
    for slot in slots.iter_mut() {
        out.push(slot.take().ok_or(TaskError::Cancelled)?);
    }
    Ok(out)
}

/// Spawn a backpressured producer that writes items into `out` and always closes `out` on exit.
pub fn spawn_producer<T, F>(
    scope: &TaskScope,
    out: Arc<Chan<T>>,
    mut produce: F,
) -> TaskId
where
    T: Send + 'static,
    F: FnMut(&mut TaskFrame) -> Option<T> + Send + 'static,
{
    let out_cancel = Arc::clone(&out);
    scope.spawn(
        0,
        move |frame| {
            frame.register_on_cancel(
                u32::MAX,
                "producer_close",
                Box::new(move |f| {
                    drop(out_cancel.cancel_send_waiter(f.id));
                    drop(out_cancel.take_send_wait_outcome(f.id));
                    out_cancel.close(Some(f.id));
                }),
            );
        },
        Box::new(move |frame| loop {
            if frame.state_tag == 1 {
                match out.take_send_wait_outcome(frame.id) {
                    Some(SendWaitOutcome::Ok) => {
                        frame.state_tag = 0;
                    }
                    Some(SendWaitOutcome::Closed(_)) => {
                        out.close(Some(frame.id));
                        frame.disarm_on_cancel(u32::MAX);
                        return TaskPoll::Completed;
                    }
                    Some(SendWaitOutcome::Cancelled(_))
                    | Some(SendWaitOutcome::TimedOut(_)) => {
                        out.close(Some(frame.id));
                        frame.disarm_on_cancel(u32::MAX);
                        return TaskPoll::Cancelled;
                    }
                    None if frame.cancelled => {
                        let _ = out.cancel_send_waiter(frame.id);
                        out.close(Some(frame.id));
                        frame.disarm_on_cancel(u32::MAX);
                        return TaskPoll::Cancelled;
                    }
                    None => return TaskPoll::Pending,
                }
            }
            if frame.cancelled {
                out.close(Some(frame.id));
                frame.disarm_on_cancel(u32::MAX);
                return TaskPoll::Cancelled;
            }
            let Some(item) = produce(frame) else {
                out.close(Some(frame.id));
                frame.disarm_on_cancel(u32::MAX);
                return TaskPoll::Completed;
            };
            match out.poll_send_wait(frame.id, item, None, 0, frame.cancelled) {
                SendWaitState::Ok => {}
                SendWaitState::Pending => {
                    frame.state_tag = 1;
                    return TaskPoll::Pending;
                }
                SendWaitState::Closed(_) => {
                    out.close(Some(frame.id));
                    frame.disarm_on_cancel(u32::MAX);
                    return TaskPoll::Completed;
                }
                SendWaitState::Cancelled(_) | SendWaitState::TimedOut(_) => {
                    out.close(Some(frame.id));
                    frame.disarm_on_cancel(u32::MAX);
                    return TaskPoll::Cancelled;
                }
            }
        }),
    )
}

/// Spawn a pipeline stage draining `input` into `output` with backpressure and structured shutdown.
///
/// Upstream close drains all already-accepted items before closing `output`. Downstream close or
/// scope cancellation closes both channels promptly so upstream producers never hang.
pub fn pipe_stage<I, O, F>(
    scope: &TaskScope,
    input: Arc<Chan<I>>,
    output: Arc<Chan<O>>,
    mut transform: F,
) -> TaskId
where
    I: Send + 'static,
    O: Send + 'static,
    F: FnMut(I) -> Result<O, TaskError> + Send + 'static,
{
    let in_cancel = Arc::clone(&input);
    let out_cancel = Arc::clone(&output);
    scope.spawn(
        0,
        move |frame| {
            frame.register_on_cancel(
                u32::MAX,
                "pipe_stage",
                Box::new(move |f| {
                    drop(out_cancel.cancel_send_waiter(f.id));
                    drop(out_cancel.take_send_wait_outcome(f.id));
                    out_cancel.close(Some(f.id));
                    drop(in_cancel.cancel_recv_waiter(f.id));
                    in_cancel.close(Some(f.id));
                }),
            );
        },
        Box::new(move |frame| {
            loop {
                if frame.state_tag == 1 {
                    // Resuming from a parked send into `output`.
                    match output.take_send_wait_outcome(frame.id) {
                        Some(SendWaitOutcome::Ok) => {
                            frame.state_tag = 0;
                        }
                        Some(SendWaitOutcome::Closed(_)) => {
                            input.close(Some(frame.id));
                            output.close(Some(frame.id));
                            frame.disarm_on_cancel(u32::MAX);
                            return TaskPoll::Completed;
                        }
                        Some(SendWaitOutcome::Cancelled(_))
                        | Some(SendWaitOutcome::TimedOut(_)) => {
                            input.close(Some(frame.id));
                            output.close(Some(frame.id));
                            frame.disarm_on_cancel(u32::MAX);
                            return TaskPoll::Cancelled;
                        }
                        None if frame.cancelled => {
                            let _ = output.cancel_send_waiter(frame.id);
                            input.close(Some(frame.id));
                            output.close(Some(frame.id));
                            frame.disarm_on_cancel(u32::MAX);
                            return TaskPoll::Cancelled;
                        }
                        None => return TaskPoll::Pending,
                    }
                }
                match input.poll_recv_wait(frame.id, None, 0, frame.cancelled) {
                    RecvWaitState::Item(item) => {
                        let mapped = match transform(item) {
                            Ok(v) => v,
                            Err(err) => {
                                input.close(Some(frame.id));
                                output.close(Some(frame.id));
                                return TaskPoll::Trapped(err.to_string());
                            }
                        };
                        match output.poll_send_wait(frame.id, mapped, None, 0, frame.cancelled) {
                            SendWaitState::Ok => {}
                            SendWaitState::Pending => {
                                frame.state_tag = 1;
                                return TaskPoll::Pending;
                            }
                            SendWaitState::Closed(_) => {
                                input.close(Some(frame.id));
                                output.close(Some(frame.id));
                                frame.disarm_on_cancel(u32::MAX);
                                return TaskPoll::Completed;
                            }
                            SendWaitState::Cancelled(_) | SendWaitState::TimedOut(_) => {
                                input.close(Some(frame.id));
                                output.close(Some(frame.id));
                                frame.disarm_on_cancel(u32::MAX);
                                return TaskPoll::Cancelled;
                            }
                        }
                    }
                    RecvWaitState::Pending => return TaskPoll::Pending,
                    RecvWaitState::Closed => {
                        output.close(Some(frame.id));
                        frame.disarm_on_cancel(u32::MAX);
                        return TaskPoll::Completed;
                    }
                    RecvWaitState::Cancelled | RecvWaitState::TimedOut => {
                        output.close(Some(frame.id));
                        frame.disarm_on_cancel(u32::MAX);
                        return TaskPoll::Cancelled;
                    }
                }
            }
        }),
    )
}

/// Handle to a bounded-mailbox actor confined to its owning [`TaskScope`].
pub struct ActorHandle<M> {
    id: TaskId,
    mailbox: Arc<Chan<M>>,
}

impl<M> Clone for ActorHandle<M> {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            mailbox: Arc::clone(&self.mailbox),
        }
    }
}

impl<M: Send + 'static> ActorHandle<M> {
    /// Task identifier of the actor loop.
    pub fn task_id(&self) -> TaskId {
        self.id
    }

    /// Non-blocking enqueue honoring mailbox capacity backpressure.
    pub fn try_send(&self, msg: M) -> crate::sync::SendOwnedResult<M> {
        self.mailbox.try_send_owned(msg)
    }

    /// Direct access to the underlying bounded mailbox channel (e.g. for `select` or inspection).
    pub fn mailbox(&self) -> &Arc<Chan<M>> {
        &self.mailbox
    }

    /// Signal graceful shutdown; accepted messages drain in FIFO order before `on_stop` runs.
    pub fn close(&self) {
        self.mailbox.close(None);
    }

    /// True once the actor mailbox has been closed.
    pub fn is_closed(&self) -> bool {
        self.mailbox.is_closed()
    }

    /// Number of queued unread messages currently buffered.
    pub fn pending_len(&self) -> usize {
        self.mailbox.len()
    }
}

/// Spawn a structured actor owning `state` inside `scope` with a bounded FIFO mailbox.
///
/// `on_stop` executes exactly once whether the actor drains normally, is cancelled, or traps.
pub fn spawn_actor<M, S, H, C>(
    scope: &TaskScope,
    mailbox_cap: usize,
    init: S,
    mut handle: H,
    on_stop: C,
) -> Result<ActorHandle<M>, TaskError>
where
    M: Send + 'static,
    S: Send + 'static,
    H: FnMut(&mut S, M) -> Result<(), TaskError> + Send + 'static,
    C: FnOnce(S) + Send + 'static,
{
    let ctx = scope.ctx();
    let mailbox = Chan::with_runtime(
        mailbox_cap,
        "actor_mailbox",
        scope.wake_callback(),
        Some(ctx.wait_graph()),
        ctx.hook(),
    )?;
    let state = Arc::new(Mutex::new(Some(init)));
    let on_stop = Arc::new(Mutex::new(Some(on_stop)));
    let st_cancel = Arc::clone(&state);
    let stop_cancel = Arc::clone(&on_stop);
    let mb_cancel = Arc::clone(&mailbox);
    let mb_loop = Arc::clone(&mailbox);
    let finish = |st: &Arc<Mutex<Option<S>>>, stop: &Arc<Mutex<Option<C>>>| {
        if let (Some(s), Some(c)) = (
            st.lock().unwrap_or_else(|e| e.into_inner()).take(),
            stop.lock().unwrap_or_else(|e| e.into_inner()).take(),
        ) {
            c(s);
        }
    };
    let id = scope.spawn(
        0,
        move |frame| {
            frame.register_on_cancel(
                u32::MAX,
                "actor_stop",
                Box::new(move |f| {
                    drop(mb_cancel.cancel_recv_waiter(f.id));
                    mb_cancel.close(Some(f.id));
                    if let (Some(s), Some(c)) = (
                        st_cancel.lock().unwrap_or_else(|e| e.into_inner()).take(),
                        stop_cancel.lock().unwrap_or_else(|e| e.into_inner()).take(),
                    ) {
                        c(s);
                    }
                }),
            );
        },
        Box::new(move |frame| loop {
            match mb_loop.poll_recv_wait(frame.id, None, 0, frame.cancelled) {
                RecvWaitState::Item(msg) => {
                    let res = {
                        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                        match guard.as_mut() {
                            Some(s) => handle(s, msg),
                            None => Ok(()),
                        }
                    };
                    if let Err(err) = res {
                        mb_loop.close(Some(frame.id));
                        return TaskPoll::Trapped(err.to_string());
                    }
                }
                RecvWaitState::Pending => return TaskPoll::Pending,
                RecvWaitState::Closed => {
                    frame.disarm_on_cancel(u32::MAX);
                    finish(&state, &on_stop);
                    return TaskPoll::Completed;
                }
                RecvWaitState::Cancelled | RecvWaitState::TimedOut => {
                    mb_loop.close(Some(frame.id));
                    return TaskPoll::Cancelled;
                }
            }
        }),
    );
    Ok(ActorHandle { id, mailbox })
}
