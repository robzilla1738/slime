//! S04 tests for `slime-tasks`: `PoolStats` counters, priority lanes + anti-starvation,
//! `ScheduleMode::Seeded` determinism, and 500k synthetic parked tasks under 1 GB.

use std::sync::{Arc, Mutex};

use slime_tasks::*;

#[test]
fn pool_stats_track_lifecycle_accurately() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let st0 = pool.stats();
    assert_eq!((st0.ready, st0.parked, st0.running, st0.live), (0, 0, 0, 0));

    let ch: Arc<Chan<u64>> =
        Chan::with_runtime(1, "stats", pool.ctx().waker(), None, None).expect("chan");
    let mut scope = pool.scope();
    let ids: Vec<TaskId> = (0..32)
        .map(|_| {
            let ch = Arc::clone(&ch);
            scope.spawn(
                24,
                |_| {},
                Box::new(move |f| match ch.poll_recv(f.id) {
                    Ok(None) => TaskPoll::Pending,
                    _ => TaskPoll::Completed,
                }),
            )
        })
        .collect();
    let st1 = pool.stats();
    assert_eq!((st1.ready, st1.parked, st1.runnable, st1.live), (32, 0, 32, 32));
    assert!(st1.committed_bytes >= 32 * 24 && st1.reserved_bytes >= st1.committed_bytes);

    for id in ids {
        assert!(pool.step_specific(id));
    }
    let st2 = pool.stats();
    assert_eq!((st2.ready, st2.parked, st2.runnable, st2.live), (0, 32, 0, 32));
    assert_eq!(st2.total_switches, 32);

    ch.close(None);
    let st3 = pool.stats();
    assert_eq!((st3.ready, st3.parked, st3.live), (32, 0, 32));
    scope.join_all().expect("join");
    let st4 = pool.stats();
    assert_eq!((st4.ready, st4.parked, st4.running, st4.live), (0, 0, 0, 0));
    assert_eq!(st4.total_switches, 64);
}

#[test]
fn priority_lanes_order_and_prevent_starvation() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let mut scope = pool.scope();
    let log = Arc::new(Mutex::new(Vec::new()));

    // Spawn 20 High tasks and 1 Low task; High runs first, but anti-starvation runs Low before all 20 finish.
    let low_log = Arc::clone(&log);
    scope.spawn_with_priority(
        0,
        TaskPriority::Low,
        |_| {},
        Box::new(move |_| {
            low_log.lock().expect("log").push("low");
            TaskPoll::Completed
        }),
    );
    for _ in 0..20 {
        let hi_log = Arc::clone(&log);
        scope.spawn_with_priority(
            0,
            TaskPriority::High,
            |_| {},
            Box::new(move |_| {
                hi_log.lock().expect("log").push("high");
                TaskPoll::Completed
            }),
        );
    }
    scope.join_all().expect("join");
    let order = log.lock().expect("log").clone();
    assert_eq!(order.len(), 21);
    assert_eq!(order[0], "high");
    let low_pos = order.iter().position(|&k| k == "low").expect("low ran");
    assert!(low_pos > 0 && low_pos < 20, "low starved at pos {low_pos}");
}

#[test]
fn seeded_schedule_is_deterministic_across_runs() {
    fn run_with_seed(seed: u64) -> Vec<u64> {
        let pool = TaskPool::new(ScheduleMode::Seeded { seed }, None);
        let mut scope = pool.scope();
        let trace = Arc::new(Mutex::new(Vec::new()));
        for i in 0..32u64 {
            let t = Arc::clone(&trace);
            scope.spawn(
                0,
                |_| {},
                Box::new(move |f| {
                    t.lock().expect("trace").push(i);
                    if f.state_tag == 0 {
                        f.state_tag = 1;
                        TaskPoll::Yielded
                    } else {
                        TaskPoll::Completed
                    }
                }),
            );
        }
        scope.join_all().expect("join");
        let out = trace.lock().expect("trace").clone();
        out
    }
    let a = run_with_seed(0x1234_5678_9abc_def0);
    let b = run_with_seed(0x1234_5678_9abc_def0);
    let c = run_with_seed(0x0fed_cba9_8765_4321);
    assert_eq!(a, b, "same seed must yield identical order");
    assert_ne!(a, c, "distinct seeds should permute ready order");
}

#[test]
fn five_hundred_thousand_parked_tasks_under_1gb() {
    const N: usize = 500_000;
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let ch: Arc<Chan<u64>> =
        Chan::with_runtime(1, "s04-500k", pool.ctx().waker(), None, None).expect("chan");
    let mut scope = pool.scope();
    for _ in 0..N {
        let ch = Arc::clone(&ch);
        let id = scope.spawn(
            16,
            |_| {},
            Box::new(move |f| match ch.poll_recv(f.id) {
                Ok(None) => TaskPoll::Pending,
                _ => TaskPoll::Completed,
            }),
        );
        assert!(pool.step_specific(id));
    }
    let st = pool.stats();
    assert_eq!(st.parked, N);
    let approx = pool.approx_task_bytes();
    eprintln!(
        "500k parked Rust tasks: approx={:.2} MiB ({:.1} B/task) committed={:.2} MiB",
        approx as f64 / (1024.0 * 1024.0),
        approx as f64 / N as f64,
        st.committed_bytes as f64 / (1024.0 * 1024.0)
    );
    assert!(approx < 1024 * 1024 * 1024, "500k exceeded 1 GiB");
    ch.close(None);
    scope.join_all().expect("join");
    assert_eq!(pool.stats().live, 0);
}

#[cfg(target_os = "linux")]
fn linux_proc_kib(field: &str) -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    proc_status_kib(&status, field)
}

fn proc_status_kib(status: &str, field: &str) -> Option<u64> {
    let mut readings = status.lines().filter_map(|line| line.strip_prefix(field));
    let mut parts = readings.next()?.split_ascii_whitespace();
    let kib = parts.next()?.parse::<u64>().ok()?;
    // Linux reports KiB as "kB". A zero or ambiguous reading cannot prove
    // the memory bound for a running process.
    (kib > 0 && parts.next() == Some("kB") && parts.next().is_none() && readings.next().is_none())
        .then_some(kib)
}

#[test]
fn proc_memory_readings_require_positive_kib() {
    for field in ["VmRSS:", "VmHWM:"] {
        let status = "Name:\ttask\nVmRSS:\t   42 kB\nVmHWM:\t   96 kB\n";
        let expected = if field == "VmRSS:" { 42 } else { 96 };
        assert_eq!(proc_status_kib(status, field), Some(expected));
        assert_eq!(proc_status_kib("Name:\ttask\n", field), None);
        assert_eq!(proc_status_kib(&status.repeat(2), field), None);
        for invalid in [
            "0 kB",
            "-1 kB",
            "bad kB",
            "42",
            "42 MB",
            "42 kB extra",
            "18446744073709551616 kB",
        ] {
            let invalid_line = format!("{field}\t{invalid}\n");
            assert_eq!(
                proc_status_kib(&invalid_line, field),
                None,
                "{invalid_line}"
            );
        }
    }
}

#[test]
fn one_million_parked_tasks_under_1gb() {
    const N: usize = 1_000_000;
    #[cfg(target_os = "linux")]
    let rss_before_kib =
        linux_proc_kib("VmRSS:").expect("positive VmRSS in /proc/self/status before parking");
    let started = std::time::Instant::now();
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let ch: Arc<Chan<u64>> =
        Chan::with_runtime(1, "s04-1m", pool.ctx().waker(), None, None).expect("chan");
    let mut scope = pool.scope();
    for _ in 0..N {
        let ch = Arc::clone(&ch);
        let id = scope.spawn(
            16,
            |_| {},
            Box::new(move |f| match ch.poll_recv(f.id) {
                Ok(None) => TaskPoll::Pending,
                _ => TaskPoll::Completed,
            }),
        );
        assert!(pool.step_specific(id));
    }
    let park_ms = started.elapsed().as_secs_f64() * 1000.0;
    let st = pool.stats();
    assert_eq!(st.parked, N);
    assert_eq!(st.live, N);
    let approx = pool.approx_task_bytes();
    #[cfg(target_os = "linux")]
    {
        let rss_after_kib =
            linux_proc_kib("VmRSS:").expect("positive VmRSS in /proc/self/status after parking");
        let hwm_kib =
            linux_proc_kib("VmHWM:").expect("positive VmHWM in /proc/self/status after parking");
        let rss_delta_kib = rss_after_kib.saturating_sub(rss_before_kib);
        let rss_delta_mib = rss_delta_kib as f64 / 1024.0;
        eprintln!(
            "1M parked Rust tasks: park={park_ms:.1}ms approx={:.2} MiB ({:.1} B/task) committed={:.2} MiB rss_delta={rss_delta_mib:.2} MiB hwm={:.2} MiB",
            approx as f64 / (1024.0 * 1024.0),
            approx as f64 / N as f64,
            st.committed_bytes as f64 / (1024.0 * 1024.0),
            hwm_kib as f64 / 1024.0
        );
        assert!(
            rss_before_kib > 0 && rss_after_kib > 0 && hwm_kib > 0,
            "expected positive VmRSS and VmHWM in /proc/self/status"
        );
        assert!(
            rss_delta_kib < 1024 * 1024,
            "1M parked Rust tasks VmRSS delta {rss_delta_mib:.2} MiB exceeded 1 GiB"
        );
        assert!(
            hwm_kib < 1024 * 1024,
            "1M parked Rust tasks VmHWM {:.2} MiB exceeded 1 GiB",
            hwm_kib as f64 / 1024.0
        );
    }
    #[cfg(not(target_os = "linux"))]
    eprintln!(
        "1M parked Rust tasks: park={park_ms:.1}ms approx={:.2} MiB ({:.1} B/task) committed={:.2} MiB",
        approx as f64 / (1024.0 * 1024.0),
        approx as f64 / N as f64,
        st.committed_bytes as f64 / (1024.0 * 1024.0)
    );
    assert!(approx < 1024 * 1024 * 1024, "1M exceeded 1 GiB");
    let drain_start = std::time::Instant::now();
    ch.close(None);
    scope.join_all().expect("join");
    let drain_ms = drain_start.elapsed().as_secs_f64() * 1000.0;
    let done = pool.stats();
    assert_eq!((done.ready, done.parked, done.running, done.live), (0, 0, 0, 0));
    eprintln!("1M parked Rust tasks drained in {drain_ms:.1}ms");
}

#[test]
fn normal_priority_does_not_starve_low() {
    let pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let mut scope = pool.scope();
    let log = Arc::new(Mutex::new(Vec::new()));
    let low_log = Arc::clone(&log);
    scope.spawn_with_priority(
        0,
        TaskPriority::Low,
        |_| {},
        Box::new(move |_| {
            low_log.lock().expect("log").push("low");
            TaskPoll::Completed
        }),
    );
    for _ in 0..40 {
        let n_log = Arc::clone(&log);
        scope.spawn_with_priority(
            0,
            TaskPriority::Normal,
            |_| {},
            Box::new(move |_| {
                n_log.lock().expect("log").push("normal");
                TaskPoll::Completed
            }),
        );
    }
    scope.join_all().expect("join");
    let order = log.lock().expect("log").clone();
    let low_pos = order.iter().position(|&k| k == "low").expect("low ran");
    assert!(low_pos > 0 && low_pos <= 16, "low starved by normal at pos {low_pos}");
}

#[test]
fn seeded_mode_high_priority_does_not_starve_low() {
    let pool = TaskPool::new(ScheduleMode::Seeded { seed: 42 }, None);
    let mut scope = pool.scope();
    let log = Arc::new(Mutex::new(Vec::new()));
    let low_log = Arc::clone(&log);
    scope.spawn_with_priority(
        0,
        TaskPriority::Low,
        |_| {},
        Box::new(move |_| {
            low_log.lock().expect("log").push("low");
            TaskPoll::Completed
        }),
    );
    for _ in 0..40 {
        let hi_log = Arc::clone(&log);
        scope.spawn_with_priority(
            0,
            TaskPriority::High,
            |_| {},
            Box::new(move |_| {
                hi_log.lock().expect("log").push("high");
                TaskPoll::Completed
            }),
        );
    }
    scope.join_all().expect("join");
    let order = log.lock().expect("log").clone();
    let low_pos = order.iter().position(|&k| k == "low").expect("low ran");
    assert!(low_pos > 0 && low_pos <= 16, "low starved in seeded mode at pos {low_pos}");
}

#[test]
fn concurrent_ready_count_never_underflows() {
    let pool = TaskPool::new(ScheduleMode::WorkStealing { threads: 4 }, None);
    let mut scope = pool.scope();
    for _ in 0..200 {
        scope.spawn(
            0,
            |_| {},
            Box::new(|f| {
                if f.state_tag < 64 {
                    f.state_tag += 1;
                    TaskPoll::Yielded
                } else {
                    TaskPoll::Completed
                }
            }),
        );
        let st = pool.stats();
        assert!(st.ready <= 1024, "ready underflowed/corrupted: {st:?}");
        assert!(st.runnable <= 1024, "runnable underflowed/corrupted: {st:?}");
    }
    for _ in 0..500 {
        let st = pool.stats();
        assert!(st.ready <= 1024, "ready underflowed/corrupted: {st:?}");
        assert!(st.runnable <= 1024, "runnable underflowed/corrupted: {st:?}");
        if st.live == 0 {
            break;
        }
        std::thread::yield_now();
    }
    scope.join_all().expect("join");
    let done = pool.stats();
    assert_eq!((done.ready, done.running, done.parked, done.live), (0, 0, 0, 0));
}
