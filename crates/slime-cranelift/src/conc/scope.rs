use super::*;

pub(crate) extern "C" fn rt_task_scope_new(ctx: *mut JitContext, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let id = host.sync.alloc_id();
        let (task_scope, cancel, wake) = {
            let pool = host.sync.pool();
            let task_scope = pool.scope();
            let cancel = task_scope.cancel_callback();
            let wake = pool.wake_callback();
            (task_scope, cancel, wake)
        };
        let runtime = Arc::new(ScopeRuntime {
            deadlock: OnceLock::new(),
            id,
            inner: Mutex::new(ScopeInner {
                scope: Some(task_scope),
                items: Vec::new(),
                limit: None,
                running_limit: None,
                has_deadline: false,
                deadline_ns: None,
                running_live: 0,
                live: 0,
                completed: 0,
                cancelled_count: 0,
                wait_gen: 0,
                waiters: Vec::new(),
                joining: false,
            }),
            cv: Condvar::new(),
            failed: Arc::new(AtomicI32::new(0)),
            cancel,
            wake,
            types: Arc::new(host.type_pool.clone()),
        });
        host.sync
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, runtime);
        host.alloc_count += 1;
        if write_raw_u64(out, id) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_task_scope_set_limit(ctx: *mut JitContext, scope_id: u64, limit: u64, running: u32) -> u32 {
    if limit == 0 {
        return TrapCode::Panic as u32;
    }
    with_host_mut(ctx, |host| {
        let scope = host
            .sync
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&scope_id)
            .cloned();
        let Some(scope) = scope else {
            return TrapCode::StaleHandle as u32;
        };
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.scope.is_none() || inner.joining {
            return TrapCode::StaleHandle as u32;
        }
        if running != 0 {
            inner.running_limit = Some(limit as usize);
        } else {
            inner.limit = Some(limit as usize);
        }
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_task_scope_set_deadline(ctx: *mut JitContext, scope_id: u64, deadline_ns: u64) -> u32 {
    with_host_mut(ctx, |host| {
        let scope = host
            .sync
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&scope_id)
            .cloned();
        let Some(scope) = scope else {
            return TrapCode::StaleHandle as u32;
        };
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.joining {
            return TrapCode::StaleHandle as u32;
        }
        if inner.has_deadline {
            return TrapCode::Panic as u32;
        }
        if inner.scope.is_none() {
            return TrapCode::StaleHandle as u32;
        }
        inner.has_deadline = true;
        inner.deadline_ns = Some(deadline_ns);
        inner.scope.as_ref().expect("live scope").set_deadline(deadline_ns);
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_task_scope_cancel(ctx: *mut JitContext, scope_id: u64) -> u32 {
    with_host_mut(ctx, |host| {
        let scope = host
            .sync
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&scope_id)
            .cloned();
        let Some(scope) = scope else {
            return TrapCode::StaleHandle as u32;
        };
        (scope.cancel)();
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_task_scope_stat(
    ctx: *mut JitContext,
    scope_id: u64,
    field: u64,
    out: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let raw_id = if scope_id != 0 {
            scope_id
        } else {
            host.current_scope_id
        };
        if raw_id == 0 {
            if field >= 8 {
                return TrapCode::Panic as u32;
            }
            return if write_raw_u64(out, 0) { 0 } else { TrapCode::Panic as u32 };
        }
        let scope = host
            .sync
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&raw_id)
            .cloned();
        let Some(scope) = scope else {
            return TrapCode::StaleHandle as u32;
        };
        let pool = host.sync.pool();
        let val = {
            let inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(ts) = inner.scope.as_ref() else {
                return TrapCode::StaleHandle as u32;
            };
            if field >= 8 {
                return TrapCode::Panic as u32;
            }
            let raw_sid = ts.id();
            match field {
                0 => inner.live as u64,
                1 => pool
                    .inspect_tasks()
                    .into_iter()
                    .filter(|t| t.scope_id == raw_sid && t.status == slime_tasks::TaskStatusSnapshot::Parked)
                    .count() as u64,
                2 => inner.completed as u64,
                3 => inner.cancelled_count as u64,
                4 => u64::from(pool.inspect_scope(raw_sid).is_some_and(|s| s.cancelled)),
                5 => u64::from(pool.inspect_scope(raw_sid).is_some_and(|s| s.timed_out)),
                6 => inner.limit.unwrap_or(0) as u64,
                _ => inner.deadline_ns.unwrap_or(0),
            }
        };
        if write_raw_u64(out, val) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

fn snapshot_scopes(sync: &JitSyncState, current: &Arc<ScopeRuntime>) -> Vec<Arc<ScopeRuntime>> {
    let mut by_id = HashMap::new();
    {
        let scopes = sync.scopes.lock().unwrap_or_else(|e| e.into_inner());
        for (&id, scope) in scopes.iter() {
            by_id.insert(id, Arc::clone(scope));
        }
    }
    by_id.insert(current.id, Arc::clone(current));
    by_id.into_values().collect()
}

fn detect_task_deadlock(
    sync: &JitSyncState,
    current: &Arc<ScopeRuntime>,
    observed_gen: u64,
    extra: &str,
) -> Option<String> {
    // Only the outer driver can know no more children will be admitted.
    // A child may have finished while we inspected the pool. In that case
    // retry admission before inferring anything from the remaining waiters.
    if !sync.pool().all_nonterminal_tasks_parked_except(None) {
        return None;
    }
    let scopes = snapshot_scopes(sync, current);
    if current.inner.lock().unwrap_or_else(|e| e.into_inner()).wait_gen != observed_gen {
        return None;
    }
    let mut lines = Vec::new();
    for scope in scopes {
        let inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        for child in &inner.items {
            if child.finished.load(Ordering::Acquire) {
                continue;
            }
            let tid = TaskId(child.tid.load(Ordering::Acquire));
            if !child.wait_slot.is_indefinite_parked() {
                return None;
            }
            lines.push((tid.0, child.wait_slot.describe()));
        }
    }
    if lines.is_empty() {
        return None;
    }
    lines.sort();
    let mut report = String::from(
        "task deadlock: every admitted task is parked with no timer or socket pending",
    );
    for (tid, wait) in lines {
        report.push_str(&format!("\n  task #{tid} waits for {wait}"));
    }
    if !extra.is_empty() {
        report.push_str("\n  ");
        report.push_str(extra);
    }
    Some(report)
}

fn abort_deadlock(sync: &JitSyncState, current: &Arc<ScopeRuntime>, report: &str) {
    let _ = current.deadlock.set(report.to_string());
    for scope in snapshot_scopes(sync, current) {
        let _ = scope.failed.compare_exchange(
            0,
            TrapCode::Panic as i32,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        let cancel = Arc::clone(&scope.cancel);
        let waiters = {
            let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.wait_gen = inner.wait_gen.wrapping_add(1);
            std::mem::take(&mut inner.waiters)
        };
        cancel();
        scope.cv.notify_all();
        for tid in waiters {
            (scope.wake)(tid);
        }
    }
}

enum RunningPermit {
    Free,
    Acquired,
    Blocked,
}

fn try_acquire_running(scope: &Arc<ScopeRuntime>, tid: TaskId, priority: bool) -> RunningPermit {
    let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
    let Some(limit) = inner.running_limit else {
        return RunningPermit::Free;
    };
    if priority || inner.running_live < limit {
        inner.running_live += 1;
        RunningPermit::Acquired
    } else {
        if !inner.waiters.contains(&tid) {
            inner.waiters.push(tid);
        }
        RunningPermit::Blocked
    }
}

fn release_running(scope: &Arc<ScopeRuntime>) {
    let waiters = {
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.running_limit.is_none() {
            return;
        }
        inner.running_live = inner.running_live.saturating_sub(1);
        if inner
            .running_limit
            .is_some_and(|limit| inner.running_live < limit)
        {
            std::mem::take(&mut inner.waiters)
        } else {
            Vec::new()
        }
    };
    scope.cv.notify_all();
    for tid in waiters {
        (scope.wake)(tid);
    }
}

fn finish_child(
    scope: &Arc<ScopeRuntime>,
    child: &Arc<ScopeChild>,
    sync: &JitSyncState,
    had_permit: bool,
    was_cancelled: bool,
    was_trapped: bool,
) {
    if child.finished.swap(true, Ordering::AcqRel) {
        return;
    }
    let tid = TaskId(child.tid.load(Ordering::Acquire));
    if tid.0 != 0 {
        sync.task_waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&tid);
    }
    let waiters = {
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        if had_permit && inner.running_limit.is_some() {
            inner.running_live = inner.running_live.saturating_sub(1);
        }
        inner.live = inner.live.saturating_sub(1);
        if was_cancelled {
            inner.cancelled_count += 1;
        } else if !was_trapped {
            inner.completed += 1;
        }
        inner.wait_gen = inner.wait_gen.wrapping_add(1);
        std::mem::take(&mut inner.waiters)
    };
    scope.cv.notify_all();
    for tid in waiters {
        (scope.wake)(tid);
    }
}

fn park_scope_tick(
    ctx: *mut JitContext,
    scope: &Arc<ScopeRuntime>,
    fiber_tid: Option<TaskId>,
    label: &str,
    observed_gen: u64,
) {
    match fiber_tid {
        Some(tid) => {
            {
                let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.wait_gen != observed_gen {
                    return;
                }
                inner.waiters.push(tid);
            }
            let _ = with_host_mut(ctx, |host| host.yield_fiber_wait(label, false, false));
            let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.waiters.retain(|waiting| *waiting != tid);
        }
        None => {
            let inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.wait_gen == observed_gen {
                let _ = scope.cv.wait_timeout(inner, Duration::from_millis(5));
            }
        }
    }
}

fn finalize_scope(
    ctx: *mut JitContext,
    hdr: DispatchHeader,
    module: &Arc<Module>,
    sync: &Arc<JitSyncState>,
    items: Vec<Arc<ScopeChild>>,
    failed: i32,
) -> i32 {
    let mut totals = ChildResult::default();
    for item in &items {
        let child = item.result.lock().unwrap_or_else(|e| e.into_inner());
        totals.stdout.push_str(&child.stdout);
        totals.allocs += child.allocs;
        totals.frees += child.frees;
        totals.drops += child.drops;
    }
    for item in items.iter().rev() {
        let cleanup = if item.started.load(Ordering::Acquire) {
            if failed == 0 { continue; }
            item.cleanup
        } else {
            item.discard
        };
        if let Some(cf) = cleanup {
            let mut ret = [0u8; 4];
            let mut child = spawn_child_host(Arc::clone(module), Arc::clone(sync), item.caps.share());
            child.step_scopes.clone_from(&item.step_scopes);
            child.inherit_inputs(item.inputs.clone());
            let _ = call_dispatch_with_child(hdr, &mut child, cf.0, &[item.ctx_arg], &mut ret);
            totals.add(&child);
        }
    }
    let _ = with_host_mut(ctx, |host| {
        host.stdout.push_str(&totals.stdout);
        host.alloc_count += totals.allocs;
        host.free_count += totals.frees;
        host.drop_count += totals.drops;
    });
    failed
}

// The scheduler wakes a cancelled parent. Its lexical child group has a
// different cancellation token and must also drain before the parent returns.
fn cancel_if_parent_stopped(ctx: *mut JitContext, scope: &ScopeRuntime) {
    if scope.failed.load(Ordering::Acquire) != 0 {
        return;
    }
    let stopped = with_host_mut(ctx, |host| {
        host.parking_fiber().is_some_and(|fiber| fiber.is_cancelled()) || host.task_cancelled()
    });
    if stopped == Some(true)
        && scope.failed.compare_exchange(0, TrapCode::Panic as i32, Ordering::AcqRel, Ordering::Acquire).is_ok()
    {
        (scope.cancel)();
    }
}

// A parent fiber waiting in a nested `tasks` block yields back to the pool, so
// it cannot wake to lend itself workers if synchronous children occupy every
// pool thread. The root driver (`fiber_tid.is_none()`) monitors all live scopes.
fn lend_stalled_scope_workers(
    sync: &Arc<JitSyncState>,
    current: &Arc<ScopeRuntime>,
    progress: &mut HashMap<u64, (usize, Instant)>,
    extra_workers: &mut Vec<std::thread::JoinHandle<()>>,
) -> Result<(), &'static str> {
    let mut scopes = snapshot_scopes(sync, current);
    scopes.sort_unstable_by_key(|a| std::cmp::Reverse(a.id));
    progress.retain(|id, _| scopes.iter().any(|s| s.id == *id));
    let now = Instant::now();
    for s in scopes {
        let inner = s.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.live == 0 {
            continue;
        }
        let entry = progress.entry(s.id).or_insert((inner.live, now));
        if entry.0 != inner.live {
            *entry = (inner.live, now);
            continue;
        }
        if now.duration_since(entry.1) < Duration::from_millis(2) {
            continue;
        }
        entry.1 = now;
        if let Some(task_scope) = inner.scope.as_ref().filter(|ts| ts.has_queued_tasks()) {
            let handle = task_scope
                .spawn_scope_worker()
                .map_err(|_| "task deadlock: could not start an extra task worker")?;
            extra_workers.push(handle);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn close_scope_and_finalize(
    ctx: *mut JitContext,
    hdr: DispatchHeader,
    module: Arc<Module>,
    sync: Arc<JitSyncState>,
    scope: Arc<ScopeRuntime>,
    scope_id: u64,
    fiber_tid: Option<TaskId>,
    extra_join: &str,
) -> i32 {
    let mut extra_workers: Vec<std::thread::JoinHandle<()>> = Vec::new();
    let mut scope_progress: HashMap<u64, (usize, Instant)> = HashMap::new();
    loop {
        let (live, wait_gen) = {
            let inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            (inner.live, inner.wait_gen)
        };
        if live == 0 {
            break;
        }
        if fiber_tid.is_some() {
            cancel_if_parent_stopped(ctx, &scope);
        } else {
            if scope.failed.load(Ordering::Acquire) == 0 {
                if let Some(report) = detect_task_deadlock(&sync, &scope, wait_gen, extra_join) {
                    abort_deadlock(&sync, &scope, &report);
                    continue;
                }
            }
            if let Err(msg) =
                lend_stalled_scope_workers(&sync, &scope, &mut scope_progress, &mut extra_workers)
            {
                abort_deadlock(&sync, &scope, msg);
                continue;
            }
        }
        let label = format!("join of scope #{scope_id}");
        park_scope_tick(ctx, &scope, fiber_tid, &label, wait_gen);
    }
    for handle in extra_workers {
        let _ = handle.join();
    }
    finish_join(ctx, hdr, module, sync, scope, scope_id)
}

fn finish_join(
    ctx: *mut JitContext,
    hdr: DispatchHeader,
    module: Arc<Module>,
    sync: Arc<JitSyncState>,
    scope: Arc<ScopeRuntime>,
    scope_id: u64,
) -> i32 {
    let task_scope = {
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.scope.take()
    };
    let mut timed_out = false;
    if let Some(mut task_scope) = task_scope {
        let _ = task_scope.join_all();
        timed_out = task_scope.timed_out();
    }
    let removed = sync
        .scopes
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&scope_id);
    if removed.is_some() {
        let _ = with_host_mut(ctx, |host| host.free_count += 1);
    }
    let items = {
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut inner.items)
    };
    let failed = scope.failed.load(Ordering::Acquire);
    let status = finalize_scope(ctx, hdr, &module, &sync, items, failed);
    if let Some(report) = scope.deadlock.get() {
        let _ = with_host_mut(ctx, |host| {
            if host.pending_trap_ops.is_none() {
                host.record_rt_trap_ops(TrapOperandKind::TaskFailure, status as u64, 0, Some(report.clone()));
            }
        });
    }
    if status != 0 {
        status
    } else if timed_out {
        3
    } else {
        0
    }
}

// A pending parent has released its worker. Register under the same
// mutex as finish_child so a wake cannot race the last outstanding child.
// Retain only a scope ID in the frame, never a pointer to a JIT stack.
fn park_compact_scope(
    ctx: *mut JitContext,
    scope: &ScopeRuntime,
    inner: &mut ScopeInner,
    state: u32,
    joining: bool,
) -> u32 {
    with_host_mut(ctx, |host| {
        let tid = host.task_id();
        let slot = host.wait_slot_for(tid);
        let Some(frame) = host.coro_exec.as_mut().and_then(|ex| ex.cur_frame.as_mut()) else {
            return TrapCode::Panic as u32;
        };
        if let Some(slot) = slot {
            let action = if joining { "join" } else { "task slot" };
            slot.begin(&format!("{action} in scope #{}", scope.id), inner.has_deadline, false);
        }
        if !inner.waiters.contains(&tid) { inner.waiters.push(tid); }
        frame.state = state;
        if joining { frame.wait = Some(super::coro::PendingWait::Join(scope.id)); }
        super::coro::CORO_PENDING
    }).unwrap_or(TrapCode::Panic as u32)
}

pub(crate) extern "C" fn rt_coro_poll_scope(
    ctx: *mut JitContext,
    intrinsic: u32,
    arg: u64,
    extra: u64,
    state: u32,
    out: *mut u8,
) -> u32 {
    use slime_mir::MirIntrinsic;
    use super::coro::PendingWait;
    let Some(Some((module, sync, resume, tid))) = with_host_mut(ctx, |host| {
        let tid = host.task_id();
        if let Some(slot) = host.wait_slot_for(tid) { slot.end(); }
        let frame = host.coro_exec.as_mut()?.cur_frame.as_mut()?;
        frame.state = 0;
        let resume = match frame.wait.take() {
            Some(PendingWait::Join(id)) => Some(id),
            None => None,
            _ => return None,
        };
        Some((Arc::clone(&host.module), Arc::clone(&host.sync), resume, tid))
    }) else { return TrapCode::Panic as u32 };
    let mut scratch = 0u64;
    let dest = if out.is_null() { std::ptr::from_mut(&mut scratch).cast() } else { out };
    let id = match (resume, module.functions[intrinsic as usize].intrinsic.as_ref()) {
        (Some(id), _) => id,
        (_, Some(MirIntrinsic::TaskScopeJoin)) => arg,
        (_, Some(MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard })) => {
            return spawn_child(ctx, arg, task_fn.0, on_cancel.map_or(-1, |f| f.0 as i32),
                discard.map_or(-1, |f| f.0 as i32), extra, dest, Some(state));
        }
        (_, Some(MirIntrinsic::TaskScopeRun { tasks, on_cancel })) => {
            // A fresh static scope has no admission limit. Its only
            // suspension point is the join, after all hooks are registered.
            let mut scope = 0u64;
            let rc = rt_task_scope_new(ctx, std::ptr::from_mut(&mut scope).cast());
            if rc != 0 { return rc; }
            for (i, child) in tasks.iter().enumerate() {
                let hook = on_cancel.get(i).map_or(-1, |f| f.0 as i32);
                let mut started = 0u64;
                let rc = rt_task_spawn(ctx, scope, child.0, hook, hook, arg,
                    std::ptr::from_mut(&mut started).cast());
                if rc != 0 { return rc; }
            }
            scope
        }
        _ => return TrapCode::Panic as u32,
    };
    let scope = sync.scopes.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned();
    let Some(scope) = scope else { return TrapCode::StaleHandle as u32 };
    cancel_if_parent_stopped(ctx, &scope);
    {
        let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.scope.is_none() || inner.joining != resume.is_some() {
            return TrapCode::StaleHandle as u32;
        }
        inner.joining = true;
        inner.waiters.retain(|&waiting| waiting != tid);
        if inner.live != 0 {
            return park_compact_scope(ctx, &scope, &mut inner, state, true);
        }
    }
    let Some(hdr) = snapshot_dispatch_header(ctx) else { return TrapCode::Panic as u32 };
    let status = finish_join(ctx, hdr, module, sync, scope, id);
    if write_raw_u32(dest, status as u32) { 0 } else { TrapCode::Panic as u32 }
}


pub(crate) extern "C" fn rt_task_spawn(
    ctx: *mut JitContext,
    scope_id: u64,
    task_fid: u32,
    cancel_fid: i32,
    discard_fid: i32,
    ctx_arg: u64,
    out: *mut u8,
) -> u32 {
    spawn_child(ctx, scope_id, task_fid, cancel_fid, discard_fid, ctx_arg, out, None)
}

#[allow(clippy::too_many_arguments)]
fn spawn_child(
    ctx: *mut JitContext,
    scope_id: u64,
    task_fid: u32,
    cancel_fid: i32,
    discard_fid: i32,
    ctx_arg: u64,
    out: *mut u8,
    compact: Option<u32>,
) -> u32 {
    let Some(hdr) = snapshot_dispatch_header(ctx) else {
        return TrapCode::Panic as u32;
    };
    let Some((scope, module, sync, coro_table)) = with_host_mut(ctx, |host| {
        let scope = host
            .sync
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&scope_id)
            .cloned();
        (
            scope,
            Arc::clone(&host.module),
            Arc::clone(&host.sync),
            host.coro_exec.as_ref().map(|ex| Arc::clone(&ex.table)).or_else(|| host.coro_table.clone()),
        )
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some(scope) = scope else {
        return TrapCode::StaleHandle as u32;
    };
    let fiber_tid = with_host_mut(ctx, |host| host.parking_fiber().map(|f| f.task_id())).flatten();
    let task_func = FuncId(task_fid);
    let cleanup = (cancel_fid >= 0).then_some(FuncId(cancel_fid as u32));
    loop {
        if compact.is_some() || fiber_tid.is_some() {
            cancel_if_parent_stopped(ctx, &scope);
        }
        if scope.failed.load(Ordering::Acquire) != 0 {
            return if write_raw_u64(out, 0) { 0 } else { TrapCode::Panic as u32 };
        }
        let (live, limit, gone, wait_gen) = {
            let inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            (
                inner.live,
                inner.limit,
                inner.scope.is_none() || inner.joining,
                inner.wait_gen,
            )
        };
        if gone {
            return TrapCode::StaleHandle as u32;
        }
        if limit.is_none_or(|lim| live < lim) {
            let (caps, buffers, parent_inputs, next_handle, step_scopes) = match with_host_mut(ctx, |host| {
                let caps = host.caps_slot.share();
                let buffers = host
                    .buffers
                    .iter()
                    .map(|(&id, buf)| (id, buf.share_for_scope()))
                    .collect();
                (caps, buffers, host.parent_inputs.clone(), host.next_table_handle, host.step_scopes.clone())
            }) {
                Some(v) => v,
                None => return TrapCode::Panic as u32,
            };
            let wait_slot = Arc::new(TaskWaitSlot::new());
            let child = Arc::new(ScopeChild {
                cleanup,
                ctx_arg,
                inputs: Some(Arc::new(ScopedInputs {
                    types: Arc::clone(&scope.types),
                    buffers,
                    parent: parent_inputs,
                    next_handle,
                })),
                caps: caps.share(),
                step_scopes,
                result: Mutex::default(),
                discard: (discard_fid >= 0).then_some(FuncId(discard_fid as u32)),
                started: AtomicBool::new(false),
                wait_slot,
                tid: AtomicU64::new(0),
                finished: AtomicBool::new(false),
                trapped: AtomicBool::new(false),
            });
            let scope_failed = Arc::clone(&scope.failed);
            let scope_cancel = Arc::clone(&scope.cancel);
            let scope_rt = Arc::clone(&scope);
            let sync_step = Arc::clone(&sync);
            let module_step = Arc::clone(&module);
            let child_setup = Arc::clone(&child);
            let child_step = Arc::clone(&child);
            let coro_entry = coro_table.as_ref()
                .filter(|ct| ct.roots.contains(&task_func))
                .and_then(|ct| {
                    ct.slots
                        .get(&task_func)
                        .map(|(slot, layout)| (Arc::clone(ct), *slot, Arc::clone(layout)))
                });
            let step: Box<dyn FnMut(&mut slime_tasks::TaskFrame) -> TaskPoll + Send> =
                if let Some((coro_tbl, coro_slot, coro_layout)) = coro_entry {
                    sync_step.coro_spawned.fetch_add(1, Ordering::Relaxed);
                    let mut root_frame: Option<Box<super::coro::CoroFrame>> = None;
                    let mut parked_host: Option<Box<JitHostState>> = None;
                    let mut has_permit = false;
                    let mut waiting_permit = false;
                    Box::new(move |frame: &mut slime_tasks::TaskFrame| -> TaskPoll {
                        if child_step.finished.load(Ordering::Acquire) {
                            return TaskPoll::Completed;
                        }
                        let canceled = frame.cancelled || scope_failed.load(Ordering::Acquire) != 0;
                        if !has_permit {
                            match try_acquire_running(&scope_rt, frame.id, canceled) {
                                RunningPermit::Free => {}
                                RunningPermit::Acquired => has_permit = true,
                                RunningPermit::Blocked => {
                                    if !waiting_permit {
                                        child_step.wait_slot.begin(
                                            &format!("task running limit in scope #{}", scope_rt.id),
                                            false,
                                            false,
                                        );
                                        waiting_permit = true;
                                    }
                                    return TaskPoll::Pending;
                                }
                            }
                        }
                        if waiting_permit {
                            child_step.wait_slot.end();
                            waiting_permit = false;
                        }
                        if root_frame.is_none() {
                            sync_step
                                .task_waits
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(frame.id, Arc::clone(&child_step.wait_slot));
                            if canceled {
                                finish_child(&scope_rt, &child_step, &sync_step, has_permit, true, false);
                                has_permit = false;
                                return TaskPoll::Cancelled;
                            }
                            let mut rf = Box::new(super::coro::CoroFrame::new(
                                &coro_layout,
                                Arc::clone(&sync_step.coro_live_frame_bytes),
                            ));
                            rf.write_root_arg(&coro_layout, ctx_arg);
                            root_frame = Some(rf);
                            child_step.started.store(true, Ordering::Release);
                        }
                        let Some(rf) = root_frame.take() else {
                            return TaskPoll::Completed;
                        };
                        let mut host = parked_host.take().unwrap_or_else(|| {
                            let reused = sync_step
                                .idle_hosts
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .pop();
                            let mut h = reused.unwrap_or_else(|| {
                                spawn_child_host(
                                    Arc::clone(&module_step),
                                    Arc::clone(&sync_step),
                                    child_step.caps.share(),
                                )
                            });
                            if !Arc::ptr_eq(&h.module, &module_step) {
                                h.module = Arc::clone(&module_step);
                            }
                            h.caps_slot = child_step.caps.share();
                            h.step_scopes.clone_from(&child_step.step_scopes);
                            h.inherit_inputs(child_step.inputs.clone());
                            h.scope_failure = Some(Arc::clone(&scope_failed));
                            h.current_scope_id = scope_rt.id;
                            Box::new(h)
                        });
                        host.coro_exec = Some(super::coro::CoroExecState {
                            cur_frame: Some(rf),
                            table: Arc::clone(&coro_tbl),
                            tid: frame.id,
                            cancelled: canceled,
                            live_bytes: Arc::clone(&sync_step.coro_live_frame_bytes),
                        });
                        let mut ret = [0u8; 4];
                        let st = crate::trampoline::call_coro_with_child(
                            hdr,
                            &coro_tbl.dispatch,
                            coro_slot,
                            &mut host,
                            task_func.0,
                            &mut ret,
                        );
                        let returned_frame = host.coro_exec.take().and_then(|mut ex| ex.cur_frame.take());
                        child_step.result.lock().unwrap_or_else(|e| e.into_inner()).add(&host);
                        if st == super::coro::CORO_PENDING {
                            root_frame = returned_frame;
                            if host.is_coro_recyclable() {
                                host.reset_for_coro_recycle();
                                let mut idle = sync_step
                                    .idle_hosts
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                if idle.len() < 64 {
                                    idle.push(*host);
                                }
                            } else {
                                host.alloc_count = 0;
                                host.alloc_bytes = 0;
                                host.buffer_copies = 0;
                                host.free_count = 0;
                                host.drop_count = 0;
                                host.stdout.clear();
                                parked_host = Some(host);
                            }
                            if has_permit {
                                release_running(&scope_rt);
                                has_permit = false;
                            }
                            frame.resumable = true;
                            TaskPoll::Pending
                        } else {
                            drop(returned_frame);
                            let rc = if st != 0 {
                                st as i32
                            } else {
                                i32::from_ne_bytes(ret)
                            };
                            if st != 0 {
                                child_step.trapped.store(true, Ordering::Release);
                                let code = TrapCode::from_u32(st).unwrap_or(TrapCode::Panic);
                                host.unwind_held_locks_with_poison(
                                    code,
                                    slime_mir::Span::synthetic(),
                                    code.as_str(),
                                );
                            }
                            if rc != 0 {
                                let _ = scope_failed.compare_exchange(
                                    0,
                                    rc,
                                    Ordering::AcqRel,
                                    Ordering::Acquire,
                                );
                                scope_cancel();
                            }
                            if host.is_coro_recyclable() {
                                host.reset_for_coro_recycle();
                                let mut idle = sync_step
                                    .idle_hosts
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                if idle.len() < 64 {
                                    idle.push(*host);
                                }
                            }
                            let was_t = child_step.trapped.load(Ordering::Acquire);
                            finish_child(
                                &scope_rt,
                                &child_step,
                                &sync_step,
                                has_permit,
                                frame.cancelled,
                                was_t,
                            );
                            has_permit = false;
                            TaskPoll::Completed
                        }
                    })
                } else {
                    sync_step.fiber_spawned.fetch_add(1, Ordering::Relaxed);
                    let mut fiber: Option<Box<crate::trampoline::fiber::TaskFiber>> = None;
                    let mut has_permit = false;
                    let mut waiting_permit = false;
                    Box::new(move |frame: &mut slime_tasks::TaskFrame| -> TaskPoll {
                if child_step.finished.load(Ordering::Acquire) {
                    return TaskPoll::Completed;
                }
                let canceled = frame.cancelled || scope_failed.load(Ordering::Acquire) != 0;
                if !has_permit {
                    match try_acquire_running(&scope_rt, frame.id, canceled) {
                        RunningPermit::Free => {}
                        RunningPermit::Acquired => has_permit = true,
                        RunningPermit::Blocked => {
                            if !waiting_permit {
                                child_step.wait_slot.begin(
                                    &format!("task running limit in scope #{}", scope_rt.id),
                                    false,
                                    false,
                                );
                                waiting_permit = true;
                            }
                            return TaskPoll::Pending;
                        }
                    }
                }
                if waiting_permit {
                    child_step.wait_slot.end();
                    waiting_permit = false;
                }
                if fiber.is_none() {
                    sync_step
                        .task_waits
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(frame.id, Arc::clone(&child_step.wait_slot));
                    if canceled {
                        finish_child(&scope_rt, &child_step, &sync_step, has_permit, true, false);
                        has_permit = false;
                        return TaskPoll::Cancelled;
                    }
                    let mod_f = Arc::clone(&module_step);
                    let sync_f = Arc::clone(&sync_step);
                    let caps_f = child_step.caps.share();
                    let scopes_f = child_step.step_scopes.clone();
                    let fail_f = Arc::clone(&scope_failed);
                    let cancel_f = Arc::clone(&scope_cancel);
                    let child_f = Arc::clone(&child_step);
                    let inputs_f = child_step.inputs.clone();
                    let cur_sid = scope_rt.id;
                    let created = crate::trampoline::fiber::TaskFiber::new(
                        frame.id,
                        Box::new(move |handle| {
                            let mut ret = [0u8; 4];
                            let mut host = spawn_child_host(mod_f, sync_f, caps_f);
                            host.step_scopes = scopes_f;
                            host.inherit_inputs(inputs_f.clone());
                            host.scope_failure = Some(Arc::clone(&fail_f));
                            host.current_scope_id = cur_sid;
                            host.fiber = Some(handle);
                            child_f.started.store(true, Ordering::Release);
                            let st = call_dispatch_with_child(
                                hdr,
                                &mut host,
                                task_func.0,
                                &[ctx_arg],
                                &mut ret,
                            );
                            child_f.result.lock().unwrap_or_else(|e| e.into_inner()).add(&host);
                            let rc = if st != 0 { st as i32 } else { i32::from_ne_bytes(ret) };
                            if st != 0 {
                                child_f.trapped.store(true, Ordering::Release);
                                let code = TrapCode::from_u32(st).unwrap_or(TrapCode::Panic);
                                host.unwind_held_locks_with_poison(
                                    code,
                                    slime_mir::Span::synthetic(),
                                    code.as_str(),
                                );
                            }
                            if rc != 0 {
                                let _ = fail_f.compare_exchange(
                                    0,
                                    rc,
                                    Ordering::AcqRel,
                                    Ordering::Acquire,
                                );
                                cancel_f();
                            }
                        }),
                    );
                    let Some(f) = created else {
                        let _ = scope_failed.compare_exchange(
                            0,
                            TrapCode::Panic as i32,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                        scope_cancel();
                        finish_child(&scope_rt, &child_step, &sync_step, has_permit, false, true);
                        has_permit = false;
                        return TaskPoll::Completed;
                    };
                    fiber = Some(f);
                }
                let Some(fib) = fiber.as_mut() else {
                    return TaskPoll::Completed;
                };
                let is_c = frame.cancelled || scope_failed.load(Ordering::Acquire) != 0;
                fib.set_cancelled(is_c);
                frame.resumable = true;
                if fib.resume() {
                    let was_t = child_step.trapped.load(Ordering::Acquire);
                    finish_child(&scope_rt, &child_step, &sync_step, has_permit, frame.cancelled, was_t);
                    has_permit = false;
                    TaskPoll::Completed
                } else {
                    if has_permit {
                        release_running(&scope_rt);
                        has_permit = false;
                    }
                    TaskPoll::Pending
                }
            })
            };
            let tid = {
                let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
                if inner.scope.is_none() || inner.joining {
                    return TrapCode::StaleHandle as u32;
                }
                if scope.failed.load(Ordering::Acquire) != 0 {
                    drop(inner);
                    return if write_raw_u64(out, 0) { 0 } else { TrapCode::Panic as u32 };
                }
                if inner.limit.is_some_and(|lim| inner.live >= lim) {
                    continue;
                }
                inner.live += 1;
                inner.items.push(Arc::clone(&child));
                let setup_child = Arc::clone(&child_setup);
                inner.scope.as_ref().expect("live scope").spawn(
                    0,
                    move |frame| {
                        frame.resumable = true;
                        setup_child.tid.store(frame.id.0, Ordering::Release);
                    },
                    step,
                )
            };
            return if write_raw_u64(out, tid.0) { 0 } else { TrapCode::Panic as u32 };
        }
        if let Some(state) = compact {
            let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.wait_gen != wait_gen || inner.limit.is_none_or(|limit| inner.live < limit) {
                continue;
            }
            return park_compact_scope(ctx, &scope, &mut inner, state, false);
        }
        if fiber_tid.is_none() {
            let extra = format!("caller waits for a task slot in scope #{scope_id}");
            if let Some(report) = detect_task_deadlock(&sync, &scope, wait_gen, &extra) {
                abort_deadlock(&sync, &scope, &report);
                // Return a rejected admission so the parent frees the pending
                // capture. The ordinary join drains children and reports it.
                return if write_raw_u64(out, 0) { 0 } else { TrapCode::Panic as u32 };
            }
        }
        let label = format!("task slot in scope #{scope_id}");
        park_scope_tick(ctx, &scope, fiber_tid, &label, wait_gen);
    }
}

pub(crate) extern "C" fn rt_task_scope_join(ctx: *mut JitContext, scope_id: u64, out: *mut u8) -> u32 {
    let Some(hdr) = snapshot_dispatch_header(ctx) else {
        return TrapCode::Panic as u32;
    };
    let Some((scope, module, sync)) = with_host_mut(ctx, |host| {
        let scope = host
            .sync
            .scopes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&scope_id)
            .cloned();
        let scope = scope.and_then(|scope| {
            let mut inner = scope.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.scope.is_none() || inner.joining {
                return None;
            }
            inner.joining = true;
            drop(inner);
            Some(scope)
        });
        (scope, Arc::clone(&host.module), Arc::clone(&host.sync))
    }) else {
        return TrapCode::Panic as u32;
    };
    let Some(scope) = scope else {
        return TrapCode::StaleHandle as u32;
    };
    let fiber_tid = with_host_mut(ctx, |host| host.parking_fiber().map(|f| f.task_id())).flatten();
    let extra = format!("caller waits for join of scope #{scope_id}");
    let trap_rc = close_scope_and_finalize(
        ctx,
        hdr,
        module,
        sync,
        scope,
        scope_id,
        fiber_tid,
        &extra,
    );
    if write_raw_u32(out, trap_rc as u32) {
        0
    } else {
        TrapCode::Panic as u32
    }
}

pub(crate) extern "C" fn rt_par_for_reduce(
    ctx: *mut JitContext,
    threads: u64,
    len: u64,
    leaf: u64,
    id_ptr: *const u8,
    elem_sz: u32,
    map_fid: u32,
    merge_fid: u32,
    user_ctx: u64,
    out_ptr: *mut u8,
) -> u32 {
    let Some(hdr) = snapshot_dispatch_header(ctx) else {
        return TrapCode::Panic as u32;
    };
    let (module, sync, par_handles, child_inputs) = match with_host_mut(ctx, |host| {
        let handles = super::par_handles::prepare_par_handles(host, map_fid, len as usize, user_ctx);
        handles.map(|h| {
            let inputs = (!host.buffers.is_empty() || host.parent_inputs.is_some()).then(|| {
                let buffers = host
                    .buffers
                    .iter()
                    .map(|(&id, buf)| (id, buf.share_for_scope()))
                    .collect();
                Arc::new(ScopedInputs {
                    types: Arc::new(host.type_pool.clone()),
                    buffers,
                    parent: host.parent_inputs.clone(),
                    next_handle: host.next_table_handle,
                })
            });
            (Arc::clone(&host.module), Arc::clone(&host.sync), h, inputs)
        })
    }) {
        Some(Ok(v)) => v,
        Some(Err(st)) => return st,
        None => return TrapCode::Panic as u32,
    };
    let n = elem_sz as usize;
    let Some(identity) = with_bytes(id_ptr, n, |b| b.to_vec()) else {
        if let Some((_, pool_mu)) = par_handles {
            let pool = pool_mu.into_inner().unwrap_or_else(|e| e.into_inner());
            let _ = with_host_mut(ctx, |host| super::par_handles::finish_par_handles(host, pool));
        }
        return TrapCode::Panic as u32;
    };
    if len > 0 {
        if let Some(k) = module
            .fork_gpu_kernels
            .iter()
            .find(|k| k.map_leaf.0 == map_fid && k.merge.0 == merge_fid)
        {
            let env_bytes = {
                let cells = sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
                cells.get(&user_ctx).and_then(|(_, _, b)| b.as_ref().map(|x| x.as_bytes().to_vec()))
            };
            if let (Some(env_bytes), Some(slay)) = (
                env_bytes,
                slime_mir::compute_struct_layout(&module, k.env_struct, slime_mir::LayoutRule::Abi),
            ) {
                let slice_at = |fi: u32, want: u32| -> Option<&[u8]> {
                    let fl = slay.fields.get(fi as usize)?;
                    let start = fl.offset as usize;
                    let end = start.checked_add(want as usize)?;
                    env_bytes.get(start..end)
                };
                let read_u64 = |off: usize| -> Option<u64> {
                    Some(u64::from_ne_bytes(env_bytes.get(off..off + 8)?.try_into().ok()?))
                };
                let out_fl = slay.fields.get(k.out_view_field as usize);
                if let (Some(wb), Some(ofl)) = (slice_at(k.world_field, k.world_bytes), out_fl) {
                    let caps: Option<Vec<&[u8]>> = k
                        .capture_fields
                        .iter()
                        .zip(&k.capture_bytes)
                        .map(|(&fi, &sz)| slice_at(fi, sz))
                        .collect();
                    let out_off = ofl.offset as usize;
                    if let (Some(caps), Some(sptr), Some(slen)) = (caps, read_u64(out_off), read_u64(out_off + 8)) {
                        if sptr != 0 && slen >= len {
                            match slime_vm::fork_gpu::try_dispatch_fork_gpu(k, len as usize, wb, &caps) {
                                Ok(Some(res_bytes)) => {
                                    let copy_ok = with_bytes_mut(sptr as usize as *mut u8, res_bytes.len(), |dst| {
                                        dst.copy_from_slice(&res_bytes);
                                    });
                                    let ret_ok = n == 0
                                        || with_bytes_mut(out_ptr, n, |dst| dst.copy_from_slice(&identity[..n]))
                                            .is_some();
                                    if let Some((_, pool_mu)) = par_handles {
                                        let pool = pool_mu.into_inner().unwrap_or_else(|e| e.into_inner());
                                        let _ = with_host_mut(ctx, |host| super::par_handles::finish_par_handles(host, pool));
                                    }
                                    return if copy_ok.is_some() && ret_ok { 0 } else { TrapCode::Panic as u32 };
                                }
                                Ok(None) => {}
                                Err(msg) => {
                                    eprintln!("[slime-forks-gpu] error: {msg}");
                                    if let Some((_, pool_mu)) = par_handles {
                                        let pool = pool_mu.into_inner().unwrap_or_else(|e| e.into_inner());
                                        let _ = with_host_mut(ctx, |host| super::par_handles::finish_par_handles(host, pool));
                                    }
                                    return TrapCode::Panic as u32;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let trapped = Arc::new(AtomicU64::new(0));
    let scopes = with_host_mut(ctx, |host| host.step_scopes.clone()).unwrap_or_default();
    let res = par_for_reduce(
        threads as usize,
        len as usize,
        leaf as usize,
        identity.clone(),
        |range| {
            let mut acc = identity.clone();
            let acc_ptr = acc.as_mut_ptr() as usize as u64;
            let mut child = spawn_child_host(
                Arc::clone(&module),
                Arc::clone(&sync),
                crate::trampoline::ScopedCapsSlot::default(),
            );
            child.step_scopes.clone_from(&scopes);
            if child_inputs.is_some() {
                child.inherit_inputs(child_inputs.clone());
            }
            if let Some((ref plan, ref pool_mu)) = par_handles {
                if let Err(st) = super::par_handles::attach_par_child(pool_mu, plan, range.clone(), &mut child) {
                    let _ = trapped.compare_exchange(0, u64::from(st), Ordering::AcqRel, Ordering::Acquire);
                    return acc;
                }
            }
            let mut dummy = [0u8; 8];
            let st = call_dispatch_with_child(
                hdr,
                &mut child,
                map_fid,
                &[range.start as u64, range.end as u64, acc_ptr, user_ctx],
                &mut dummy,
            );
            if st != 0 {
                let code = TrapCode::from_u32(st).unwrap_or(TrapCode::Panic);
                child.unwind_held_locks_with_poison(code, slime_mir::Span::synthetic(), code.as_str());
                let _ = trapped.compare_exchange(0, u64::from(st), Ordering::AcqRel, Ordering::Acquire);
            }
            if let Some((ref plan, ref pool_mu)) = par_handles {
                super::par_handles::merge_par_child(pool_mu, plan, range, &mut child);
            }
            acc
        },
        |mut left, mut right| {
            let mut out = identity.clone();
            let lptr = left.as_mut_ptr() as usize as u64;
            let rptr = right.as_mut_ptr() as usize as u64;
            let optr = out.as_mut_ptr() as usize as u64;
            let mut child = spawn_child_host(
                Arc::clone(&module),
                Arc::clone(&sync),
                crate::trampoline::ScopedCapsSlot::default(),
            );
            child.step_scopes.clone_from(&scopes);
            let mut dummy = [0u8; 8];
            let st = call_dispatch_with_child(
                hdr,
                &mut child,
                merge_fid,
                &[lptr, rptr, optr, user_ctx],
                &mut dummy,
            );
            if st != 0 {
                let code = TrapCode::from_u32(st).unwrap_or(TrapCode::Panic);
                child.unwind_held_locks_with_poison(code, slime_mir::Span::synthetic(), code.as_str());
                let _ = trapped.compare_exchange(0, u64::from(st), Ordering::AcqRel, Ordering::Acquire);
            }
            out
        },
    );
    let fin_err = if let Some((_, pool_mu)) = par_handles {
        let pool = pool_mu.into_inner().unwrap_or_else(|e| e.into_inner());
        match with_host_mut(ctx, |host| super::par_handles::finish_par_handles(host, pool)) {
            Some(Ok(())) => 0,
            Some(Err(st)) => st,
            None => TrapCode::Panic as u32,
        }
    } else {
        0
    };
    let tr = trapped.load(Ordering::Acquire);
    if tr != 0 {
        return tr as u32;
    }
    if fin_err != 0 {
        return fin_err;
    }
    if n > 0 && with_bytes_mut(out_ptr, n, |dst| dst.copy_from_slice(&res[..n])).is_none() {
        return TrapCode::Panic as u32;
    }
    0
}
