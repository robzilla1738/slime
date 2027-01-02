//! Drive real JIT fibers one step at a time. No wall-clock sleeps or port races.
use super::*;
use crate::trampoline::{fiber::TaskFiber, with_scoped_host, DispatchTable, ScopedCapsSlot};
use slime_tasks::TaskScope;
use slime_vm::ScriptedCapabilities;

fn spawn_fiber<T: Send + Sync + 'static>(
    scope: &TaskScope,
    sync: &Arc<JitSyncState>,
    slot: ScopedCapsSlot,
    call: impl FnOnce(&mut JitHostState) -> T + Send + 'static,
) -> (TaskId, Arc<OnceLock<T>>) {
    let sync = Arc::clone(sync);
    let output = Arc::new(OnceLock::new());
    let result = Arc::clone(&output);
    let mut entry = Some(Box::new(move |handle| {
        let mut child = spawn_child_host(Arc::new(Module::new("park")), sync, slot);
        child.fiber = Some(handle);
        let _ = result.set(call(&mut child));
    }));
    let mut fiber = None;
    let task = scope.spawn(
        0,
        |_| {},
        Box::new(move |frame| {
            if let Some(start) = entry.take() {
                fiber = TaskFiber::new(frame.id, start);
            }
            let fiber = fiber.as_mut().expect("fiber stack");
            fiber.set_cancelled(frame.cancelled);
            frame.resumable = !fiber.resume();
            if frame.resumable {
                TaskPoll::Pending
            } else {
                TaskPoll::Completed
            }
        }),
    );
    (task, output)
}

fn run_fiber<T: Send + Sync + 'static>(
    caps: &mut ScriptedCapabilities,
    call: impl FnOnce(&mut JitHostState) -> T + Send + 'static,
    after_first_step: impl FnOnce(&TaskPool, &TaskScope),
) -> T {
    let sync = Arc::new(JitSyncState::new());
    let pool = sync
        .pool
        .get_or_init(|| TaskPool::new(ScheduleMode::Deterministic, None));
    ScopedCapsSlot::default().with_caps(caps, |slot| {
        let mut scope = pool.scope();
        let (task, output) = spawn_fiber(&scope, &sync, slot.share(), call);
        assert!(pool.step_specific(task));
        after_first_step(pool, &scope);
        if output.get().is_none() {
            assert!(pool.step_specific(task), "task was never woken");
        }
        assert_eq!(pool.parked_count(), 0);
        assert_eq!(pool.fire_expired_timers(u64::MAX), 0, "stale wake");
        scope.join_all().expect("scope finished");
        Arc::into_inner(output)
            .and_then(OnceLock::into_inner)
            .expect("fiber result")
    })
}

fn fire_timer(pool: &TaskPool, _: &TaskScope) {
    assert_eq!(pool.parked_count(), 1);
    assert_eq!(pool.fire_expired_timers(u64::MAX), 1);
}

#[test]
fn blocked_reads_park_then_retry_with_nonblocking_probes() {
    let mut caps = ScriptedCapabilities::new();
    let method = "tcpstream_read_into";
    caps.push_response("Net", method, net_error(IoErrorKind::WouldBlock));
    caps.push_response("Clock", "now_ns", Value::U64(10));
    let reply = Value::Enum {
        id: slime_mir::EnumId(0),
        variant: 0,
        payload: vec![Value::Array(vec![Value::U32(42)])],
    };
    caps.push_response("Net", method, reply.clone());
    let result = run_fiber(
        &mut caps,
        move |host| {
            host.call_capability(
                "Net",
                method,
                vec![Value::U64(1), Value::U64(8), Value::U64(500)],
            )
        },
        fire_timer,
    );
    assert_eq!(result, Some(Ok(reply)));
    assert_eq!(caps.log.len(), 3);
    assert_eq!(caps.log[0].2[2], Value::U64(0));
    assert_eq!(caps.log[2].2, caps.log[0].2);
}

#[test]
fn readiness_probe_timeout_retries_until_the_original_deadline() {
    let mut caps = ScriptedCapabilities::new();
    let method = "tcpstream_poll_ready";
    for now in [10, 20] {
        caps.push_response("Net", method, net_error(IoErrorKind::TimedOut));
        caps.push_response("Clock", "now_ns", Value::U64(now));
    }
    let result = run_fiber(
        &mut caps,
        move |host| {
            host.call_capability(
                "Net",
                method,
                vec![Value::U64(1), Value::U32(1), Value::U64(20)],
            )
        },
        fire_timer,
    );
    assert_eq!(result, Some(Ok(net_error(IoErrorKind::TimedOut))));
    assert_eq!(caps.log.len(), 4);
    assert_eq!(caps.log[0].2[2], Value::U64(0));
    assert_eq!(caps.log[2].2, caps.log[0].2);
}

#[test]
fn cancelled_wait_unregisters_its_alarm_and_never_retries() {
    let mut caps = ScriptedCapabilities::new();
    let method = "tcplistener_accept";
    caps.push_response("Net", method, net_error(IoErrorKind::WouldBlock));
    let result = run_fiber(
        &mut caps,
        move |host| host.call_capability("Net", method, vec![Value::U64(1), Value::U64(u64::MAX)]),
        |pool, scope| {
            assert_eq!(pool.parked_count(), 1);
            scope.cancel_all();
        },
    );
    assert_eq!(result, Some(Ok(net_error(IoErrorKind::Cancelled))));
    assert_eq!(caps.log.len(), 1);
}

#[test]
fn poll_and_expired_deadline_never_park() {
    for deadline in [0, 10] {
        let mut caps = ScriptedCapabilities::new();
        let method = "tcplistener_accept";
        caps.push_response("Net", method, net_error(IoErrorKind::WouldBlock));
        caps.push_response("Clock", "now_ns", Value::U64(10));
        let result = run_fiber(
            &mut caps,
            move |host| {
                host.call_capability("Net", method, vec![Value::U64(1), Value::U64(deadline)])
            },
            |pool, _| assert_eq!(pool.parked_count(), 0),
        );
        let expected = if deadline == 0 {
            IoErrorKind::WouldBlock
        } else {
            IoErrorKind::TimedOut
        };
        assert_eq!(result, Some(Ok(net_error(expected))));
        assert_eq!(caps.log.len(), if deadline == 0 { 1 } else { 2 });
    }
}

#[test]
fn multiplexed_wait_parks_until_a_visitor_arrives() {
    let mut caps = ScriptedCapabilities::new();
    let method = "tcplistener_accept";
    caps.push_response("Net", method, net_error(IoErrorKind::WouldBlock));
    caps.push_response(
        "Net",
        method,
        Value::Enum {
            id: slime_mir::EnumId(0),
            variant: 0,
            payload: vec![Value::Tuple(vec![Value::U64(42)])],
        },
    );
    let outcome = run_fiber(
        &mut caps,
        |host| {
            with_scoped_host(&DispatchTable::new(0), host, 1, |ctx| {
                let mut chan = [0u8; 8];
                let mut stream = [0u8; 8];
                let mut kind = [255u8; 4];
                let mut empty = [0u8; 8];
                let mut ready = [0u8; 8];
                let mut message = [0u8; 4];
                let create = rt_chan_new(ctx, 1, 4, chan.as_mut_ptr());
                let status = rt_net_wait(
                    ctx,
                    1,
                    empty.as_mut_ptr(),
                    u64::from_ne_bytes(chan),
                    u64::MAX,
                    stream.as_mut_ptr(),
                    ready.as_mut_ptr(),
                    message.as_mut_ptr(),
                    4,
                    kind.as_mut_ptr(),
                );
                (
                    create,
                    status,
                    u32::from_ne_bytes(kind),
                    u64::from_ne_bytes(stream),
                )
            })
        },
        fire_timer,
    );
    assert_eq!(outcome, (0, 0, 0, 42));
}

#[test]
fn lock_with_parks_contenders_and_keeps_ownership_across_workers() {
    extern "C" fn callback(ctx: *mut JitContext, args: *const u64, _: *mut u8) -> u32 {
        let Some((ptr, id)) = crate::trampoline::with_u64_slice(args, 2, |a| (a[0], a[1])) else {
            return 1;
        };
        if rt_lock_acquire(ctx, id) != TrapCode::Panic as u32 {
            return 2;
        }
        if with_host_mut(ctx, |host| host.wait_for_net(monotonic_now_ns())) != Some(true) {
            return 3;
        }
        if !write_raw_u64(ptr as *mut u8, 42) {
            return 4;
        }
        0
    }

    let mut host = JitHostState::new(Arc::new(Module::new("lock"))).expect("host");
    let sync = Arc::clone(&host.sync);
    let pool = sync
        .pool
        .get_or_init(|| TaskPool::new(ScheduleMode::Deterministic, None));
    let mut bytes = [0u8; 8];
    let status = with_scoped_host(&DispatchTable::new(0), &mut host, 1, |ctx| {
        rt_lock_new(ctx, [1u8; 8].as_ptr(), 8, bytes.as_mut_ptr())
    });
    assert_eq!(status, 0);
    let id = u64::from_ne_bytes(bytes);
    let mut scope = pool.scope();
    let mut cancelled = pool.scope();
    let (owner, owner_status) = spawn_fiber(&scope, &sync, Default::default(), move |host| {
        let dispatch = DispatchTable::new(1);
        dispatch.store(FuncId(0), callback as *const u8);
        with_scoped_host(&dispatch, host, 4, |ctx| {
            rt_lock_with(ctx, id, 0, id, 0, std::ptr::null_mut())
        })
    });
    let contend = move |host: &mut JitHostState| {
        host.lock_acquire(id)?;
        host.lock_release(id)
    };
    let (first, first_status) = spawn_fiber(&cancelled, &sync, Default::default(), contend);
    let (second, second_status) = spawn_fiber(&scope, &sync, Default::default(), contend);

    for task in [owner, first, second] {
        assert!(pool.step_specific(task));
    }
    assert_eq!(pool.parked_count(), 3);
    cancelled.cancel_all();
    assert!(pool.step_specific(first));
    assert_eq!(first_status.get(), Some(&Err(TrapCode::Panic)));

    assert_eq!(pool.fire_expired_timers(u64::MAX), 1);
    std::thread::scope(|threads| {
        threads.spawn(|| assert!(pool.step_specific(owner)));
    });
    assert_eq!(owner_status.get(), Some(&0));
    assert!(
        pool.step_specific(second),
        "cancelled waiter stranded its successor"
    );
    assert_eq!(second_status.get(), Some(&Ok(())));
    let (lock, _) = sync.lock_entry(id).expect("live lock");
    assert_eq!(lock.inspect(|data| data.clone()), 42u64.to_ne_bytes());
    assert_eq!(pool.parked_count(), 0);
    scope.join_all().expect("scope finished");
    cancelled.join_all().expect("cancelled waiter finished");
}
