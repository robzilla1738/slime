//! T12 Phase B: multicore non-blocking TCP echo throughput benchmark against an
//! idiomatic multi-threaded Rust baseline, plus a 50,000-operation randomized
//! concurrent fuzz test over `TaskPool`, `Chan`, and `Lock`.

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use slime_tasks::{
    Chan, FrameRef, Lock, ScheduleMode, TaskError, TaskId, TaskPoll, TaskPool,
};

const THREADS: usize = 4;
const CLIENTS: usize = 32;
const PAYLOAD_LEN: usize = 256;
const HEADER_LEN: usize = 4;
const FRAME_LEN: usize = HEADER_LEN + PAYLOAD_LEN;
const MAX_ECHOES_PER_TURN: usize = 16;
const OFFSET_REF: FrameRef = FrameRef::new(0, 0);

const STATE_AWAIT_STREAM: u32 = 0;
const STATE_READ: u32 = 1;
const STATE_WRITE: u32 = 2;

const FUZZ_SEED: u64 = 0x51A4_E12B_7C3D_9F01;
const FUZZ_TARGET_OPS: usize = 50_000;

struct ConnState {
    stream: TcpStream,
    buf: Vec<u8>,
    offset: usize,
    writing: bool,
}

impl ConnState {
    fn new(stream: TcpStream, payload_len: usize) -> Self {
        Self {
            stream,
            buf: vec![0u8; payload_len],
            offset: 0,
            writing: false,
        }
    }

    /// Returns `Ok(true)` when finished (EOF), `Ok(false)` on `WouldBlock` or turn cap.
    fn drive(&mut self) -> io::Result<bool> {
        drive_echo_buf(&mut self.stream, &mut self.buf, &mut self.offset, &mut self.writing)
    }
}

fn drive_echo_buf(
    stream: &mut TcpStream,
    buf: &mut [u8],
    offset: &mut usize,
    writing: &mut bool,
) -> io::Result<bool> {
    let mut completed = 0usize;
    loop {
        if !*writing {
            match stream.read(&mut buf[*offset..]) {
                Ok(0) => return Ok(true),
                Ok(n) => {
                    *offset += n;
                    if *offset == buf.len() {
                        *writing = true;
                        *offset = 0;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e),
            }
        } else {
            match stream.write(&buf[*offset..]) {
                Ok(0) => return Ok(true),
                Ok(n) => {
                    *offset += n;
                    if *offset == buf.len() {
                        *writing = false;
                        *offset = 0;
                        completed += 1;
                        if completed >= MAX_ECHOES_PER_TURN {
                            return Ok(false);
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e),
            }
        }
    }
}

fn spawn_slime_echo_server(
    threads: usize,
    clients: usize,
    payload_len: usize,
) -> io::Result<(SocketAddr, thread::JoinHandle<Result<(), TaskError>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;

    let handle = thread::spawn(move || {
        let pool = TaskPool::new(ScheduleMode::WorkStealing { threads }, None);
        let ctx = pool.ctx();
        let accept_ch: Arc<Chan<TcpStream>> = Chan::with_runtime(
            clients.max(1),
            "tcp_accept",
            ctx.waker(),
            Some(ctx.wait_graph()),
            None,
        )?;
        let mut scope = pool.scope();

        // Resumable non-blocking accept task.
        let accept_tx = Arc::clone(&accept_ch);
        let mut accepted = 0usize;
        let mut pending_stream: Option<TcpStream> = None;
        scope.spawn(
            0,
            |_| {},
            Box::new(move |frame| {
                if let Some(stream) = pending_stream.take() {
                    match accept_tx.poll_send(frame.id, stream) {
                        Ok(true) => {
                            accepted += 1;
                            if accepted >= clients {
                                accept_tx.close(Some(frame.id));
                                return TaskPoll::Completed;
                            }
                            return TaskPoll::Yielded;
                        }
                        Ok(false) => return TaskPoll::Pending,
                        Err(e) => return TaskPoll::Trapped(e.to_string()),
                    }
                }
                if frame.state_tag == 1 {
                    match accept_tx.take_send_result(frame.id) {
                        Some(Ok(())) => {
                            frame.state_tag = 0;
                            accepted += 1;
                            if accepted >= clients {
                                accept_tx.close(Some(frame.id));
                                return TaskPoll::Completed;
                            }
                        }
                        Some(Err(e)) => return TaskPoll::Trapped(e.to_string()),
                        None => return TaskPoll::Pending,
                    }
                }
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if let Err(e) = stream.set_nonblocking(true) {
                                return TaskPoll::Trapped(e.to_string());
                            }
                            if let Err(e) = stream.set_nodelay(true) {
                                return TaskPoll::Trapped(e.to_string());
                            }
                            match accept_tx.poll_send(frame.id, stream) {
                                Ok(true) => {
                                    accepted += 1;
                                    if accepted >= clients {
                                        accept_tx.close(Some(frame.id));
                                        return TaskPoll::Completed;
                                    }
                                }
                                Ok(false) => {
                                    frame.state_tag = 1;
                                    return TaskPoll::Pending;
                                }
                                Err(e) => return TaskPoll::Trapped(e.to_string()),
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            return TaskPoll::Yielded;
                        }
                        Err(e) => return TaskPoll::Trapped(e.to_string()),
                    }
                }
            }),
        );

        // Resumable non-blocking connection echo tasks storing offset + payload in TaskFrame.
        for _ in 0..clients {
            let rx = Arc::clone(&accept_ch);
            let mut stream: Option<TcpStream> = None;
            scope.spawn(
                FRAME_LEN,
                |frame| {
                    frame.state_tag = STATE_AWAIT_STREAM;
                },
                Box::new(move |frame| {
                    if frame.state_tag == STATE_AWAIT_STREAM {
                        match rx.poll_recv(frame.id) {
                            Ok(Some(s)) => {
                                stream = Some(s);
                                frame.state_tag = STATE_READ;
                                if let Err(e) = frame.write_u32(OFFSET_REF, 0) {
                                    return TaskPoll::Trapped(e.to_string());
                                }
                            }
                            Ok(None) => return TaskPoll::Pending,
                            Err(_) => return TaskPoll::Completed,
                        }
                    }
                    let Some(s) = stream.as_mut() else {
                        return TaskPoll::Trapped("missing accepted stream".into());
                    };
                    let mut offset = match frame.read_u32(OFFSET_REF) {
                        Ok(v) => v as usize,
                        Err(e) => return TaskPoll::Trapped(e.to_string()),
                    };
                    let mut writing = frame.state_tag == STATE_WRITE;
                    let end = HEADER_LEN + payload_len;
                    let done = match drive_echo_buf(
                        s,
                        &mut frame.bytes[HEADER_LEN..end],
                        &mut offset,
                        &mut writing,
                    ) {
                        Ok(done) => done,
                        Err(e) => return TaskPoll::Trapped(e.to_string()),
                    };
                    if done {
                        return TaskPoll::Completed;
                    }
                    frame.state_tag = if writing { STATE_WRITE } else { STATE_READ };
                    if let Err(e) = frame.write_u32(OFFSET_REF, offset as u32) {
                        return TaskPoll::Trapped(e.to_string());
                    }
                    TaskPoll::Yielded
                }),
            );
        }

        scope.join_all()
    });

    Ok((addr, handle))
}

fn spawn_baseline_echo_server(
    threads: usize,
    clients: usize,
    payload_len: usize,
) -> io::Result<(SocketAddr, thread::JoinHandle<io::Result<()>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;

    let handle = thread::spawn(move || {
        let mut senders = Vec::with_capacity(threads);
        let mut workers = Vec::with_capacity(threads);
        let per_worker: Vec<usize> = (0..threads)
            .map(|w| clients / threads + usize::from(w < (clients % threads)))
            .collect();

        for expected in per_worker {
            let (tx, rx) = mpsc::channel::<TcpStream>();
            senders.push(tx);
            workers.push(thread::spawn(move || -> io::Result<()> {
                let mut conns: VecDeque<ConnState> = VecDeque::with_capacity(expected);
                let mut accepted = 0usize;
                while accepted < expected || !conns.is_empty() {
                    while accepted < expected {
                        match rx.try_recv() {
                            Ok(s) => {
                                conns.push_back(ConnState::new(s, payload_len));
                                accepted += 1;
                            }
                            Err(mpsc::TryRecvError::Empty) => break,
                            Err(mpsc::TryRecvError::Disconnected) => {
                                accepted = expected;
                                break;
                            }
                        }
                    }
                    if let Some(mut conn) = conns.pop_front() {
                        if !conn.drive()? {
                            conns.push_back(conn);
                        }
                    } else if accepted < expected {
                        match rx.recv() {
                            Ok(s) => {
                                conns.push_back(ConnState::new(s, payload_len));
                                accepted += 1;
                            }
                            Err(_) => break,
                        }
                    }
                }
                Ok(())
            }));
        }

        for i in 0..clients {
            let (stream, _) = listener.accept()?;
            stream.set_nonblocking(true)?;
            stream.set_nodelay(true)?;
            let _ = senders[i % threads].send(stream);
        }
        drop(senders);

        for w in workers {
            w.join()
                .map_err(|_| io::Error::other("baseline worker panicked"))??;
        }
        Ok(())
    });

    Ok((addr, handle))
}

fn fill_pattern(buf: &mut [u8], client_id: usize, seq: usize) {
    let tag = ((client_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) ^ (seq as u64);
    for (i, b) in buf.iter_mut().enumerate() {
        *b = tag.rotate_left((i & 63) as u32) as u8 ^ (i as u8);
    }
}

fn run_clients(
    addr: SocketAddr,
    clients: usize,
    payload_len: usize,
    warmup: usize,
    measured: usize,
) -> io::Result<Duration> {
    let barrier = Arc::new(Barrier::new(clients));
    let start_slot: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let elapsed_slot: Arc<Mutex<Option<Duration>>> = Arc::new(Mutex::new(None));
    let mut handles = Vec::with_capacity(clients);

    for cid in 0..clients {
        let barrier = Arc::clone(&barrier);
        let start_slot = Arc::clone(&start_slot);
        let elapsed_slot = Arc::clone(&elapsed_slot);
        handles.push(thread::spawn(move || -> io::Result<()> {
            let mut stream = TcpStream::connect(addr)?;
            stream.set_nodelay(true)?;
            let mut tx = vec![0u8; payload_len];
            let mut rx = vec![0u8; payload_len];

            for seq in 0..warmup {
                fill_pattern(&mut tx, cid, seq);
                stream.write_all(&tx)?;
                stream.read_exact(&mut rx)?;
                if rx != tx {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "warmup echo mismatch",
                    ));
                }
            }

            if barrier.wait().is_leader() {
                if let Ok(mut g) = start_slot.lock() {
                    *g = Some(Instant::now());
                }
            }
            let _ = barrier.wait();

            for seq in 0..measured {
                fill_pattern(&mut tx, cid, warmup + seq);
                stream.write_all(&tx)?;
                stream.read_exact(&mut rx)?;
                if rx != tx {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "measured echo mismatch",
                    ));
                }
            }

            if barrier.wait().is_leader() {
                let start = start_slot
                    .lock()
                    .ok()
                    .and_then(|g| *g)
                    .ok_or_else(|| io::Error::other("missing start instant"))?;
                if let Ok(mut g) = elapsed_slot.lock() {
                    *g = Some(start.elapsed());
                }
            }
            Ok(())
        }));
    }

    for h in handles {
        h.join()
            .map_err(|_| io::Error::other("client thread panicked"))??;
    }
    elapsed_slot
        .lock()
        .ok()
        .and_then(|g| *g)
        .ok_or_else(|| io::Error::other("missing elapsed duration"))
}

fn median(mut vals: Vec<f64>) -> f64 {
    vals.sort_by(|a, b| a.total_cmp(b));
    vals[vals.len() / 2]
}

#[test]
fn multicore_nonblocking_tcp_echo_parity_vs_baseline_rust() -> Result<(), Box<dyn std::error::Error>>
{
    let (warmup, measured, rounds) = if cfg!(debug_assertions) {
        (10usize, 50usize, 1usize)
    } else {
        (100usize, 1000usize, 3usize)
    };
    let total_reqs = (CLIENTS * measured) as f64;
    let total_mb_oneway = total_reqs * (PAYLOAD_LEN as f64) / (1024.0 * 1024.0);

    let mut slime_rps = Vec::with_capacity(rounds);
    let mut base_rps = Vec::with_capacity(rounds);

    for round in 0..rounds {
        let slime_first = round % 2 == 1;
        for is_slime in [slime_first, !slime_first] {
            if is_slime {
                let (addr, srv) = spawn_slime_echo_server(THREADS, CLIENTS, PAYLOAD_LEN)?;
                let elapsed = run_clients(addr, CLIENTS, PAYLOAD_LEN, warmup, measured)?;
                srv.join().map_err(|_| io::Error::other("slime server panicked"))??;
                let secs = elapsed.as_secs_f64();
                let rps = total_reqs / secs;
                eprintln!(
                    "[tcp-echo] round={round} slime_tasks: {rps:.0} req/s ({:.2} MB/s payload, {:.2} MB/s round-trip, {:.3}s)",
                    total_mb_oneway / secs,
                    2.0 * total_mb_oneway / secs,
                    secs,
                );
                slime_rps.push(rps);
            } else {
                let (addr, srv) = spawn_baseline_echo_server(THREADS, CLIENTS, PAYLOAD_LEN)?;
                let elapsed = run_clients(addr, CLIENTS, PAYLOAD_LEN, warmup, measured)?;
                srv.join().map_err(|_| io::Error::other("baseline server panicked"))??;
                let secs = elapsed.as_secs_f64();
                let rps = total_reqs / secs;
                eprintln!(
                    "[tcp-echo] round={round} baseline_rust: {rps:.0} req/s ({:.2} MB/s payload, {:.2} MB/s round-trip, {:.3}s)",
                    total_mb_oneway / secs,
                    2.0 * total_mb_oneway / secs,
                    secs,
                );
                base_rps.push(rps);
            }
        }
    }

    let med_slime = median(slime_rps);
    let med_base = median(base_rps);
    let ratio = med_slime / med_base;
    let med_slime_mb = med_slime * (PAYLOAD_LEN as f64) / (1024.0 * 1024.0);
    let med_base_mb = med_base * (PAYLOAD_LEN as f64) / (1024.0 * 1024.0);
    eprintln!(
        "[tcp-echo] MEDIAN ({THREADS} threads, {CLIENTS} clients, {PAYLOAD_LEN}B): \
         slime_tasks={med_slime:.0} req/s ({med_slime_mb:.2} MB/s) | \
         baseline_rust={med_base:.0} req/s ({med_base_mb:.2} MB/s) | \
         ratio={ratio:.3}x"
    );

    let enforce_timing = !cfg!(debug_assertions)
        && std::env::var_os("SLIME_ENFORCE_TIMING").as_deref() != Some(std::ffi::OsStr::new("0"));
    if enforce_timing {
        assert!(
            ratio >= 0.90,
            "slime_tasks TCP echo throughput ratio {ratio:.3}x below 0.90x target \
             (slime={med_slime:.0} req/s vs baseline={med_base:.0} req/s)"
        );
    }
    Ok(())
}

/* ---------- 50,000-op Randomized Concurrent Rust Fuzz Test ---------- */

struct XorShift64(u64);

impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(2_685_821_657_736_338_717)
    }

    fn range(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        if lo >= hi_inclusive {
            return lo;
        }
        lo + (self.next() as usize % (hi_inclusive - lo + 1))
    }
}

fn item_token(trial: u64, idx: u64) -> u64 {
    (((trial + 1) << 16) | (idx + 1)).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

fn run_fuzz_mpmc_pipeline(pool: &TaskPool, rng: &mut XorShift64, trial: u64) -> Result<usize, TaskError> {
    let cap = rng.range(1, 8);
    let producers = rng.range(1, 4);
    let consumers = rng.range(1, 4);
    let items = rng.range(8, 32) as u64;
    let ctx = pool.ctx();
    let ch: Arc<Chan<u64>> =
        Chan::with_runtime(cap, "fuzz_ch", ctx.waker(), Some(ctx.wait_graph()), None)?;
    let acc: Arc<Lock<(u64, u64, u64)>> =
        Lock::new((0, 0, 0), "fuzz_acc", Some(ctx.waker()), Some(ctx.wait_graph()), None);
    let prod_done = Arc::new(AtomicUsize::new(0));
    let ops = Arc::new(AtomicUsize::new(0));
    let mut scope = pool.scope();

    for p in 0..producers {
        let ch = Arc::clone(&ch);
        let prod_done = Arc::clone(&prod_done);
        let ops = Arc::clone(&ops);
        let yield_mask = rng.range(0, 3) as u64;
        scope.spawn(
            16,
            move |f| {
                let _ = f.write_u64(FrameRef::new(0, 0), p as u64);
                let _ = f.write_u64(FrameRef::new(1, 8), 0);
            },
            Box::new(move |f| {
                let mut idx = f.read_u64(FrameRef::new(0, 0)).unwrap_or(0);
                let ticks = f.read_u64(FrameRef::new(1, 8)).unwrap_or(0).wrapping_add(1);
                let _ = f.write_u64(FrameRef::new(1, 8), ticks);
                if f.state_tag == 1 {
                    match ch.take_send_result(f.id) {
                        Some(Ok(())) => {
                            f.state_tag = 0;
                            idx += producers as u64;
                            let _ = f.write_u64(FrameRef::new(0, 0), idx);
                            ops.fetch_add(1, Ordering::Relaxed);
                        }
                        Some(Err(_)) => return TaskPoll::Cancelled,
                        None => return TaskPoll::Pending,
                    }
                }
                if idx >= items {
                    if prod_done.fetch_add(1, Ordering::AcqRel) + 1 == producers {
                        ch.close(Some(f.id));
                    }
                    return TaskPoll::Completed;
                }
                if (ticks & 3) == yield_mask {
                    return TaskPoll::Yielded;
                }
                match ch.poll_send(f.id, item_token(trial, idx)) {
                    Ok(true) => {
                        let _ = f.write_u64(FrameRef::new(0, 0), idx + producers as u64);
                        ops.fetch_add(1, Ordering::Relaxed);
                        TaskPoll::Yielded
                    }
                    Ok(false) => {
                        f.state_tag = 1;
                        TaskPoll::Pending
                    }
                    Err(_) => TaskPoll::Cancelled,
                }
            }),
        );
    }

    for _ in 0..consumers {
        let ch = Arc::clone(&ch);
        let acc = Arc::clone(&acc);
        let ops = Arc::clone(&ops);
        scope.spawn(
            8,
            |_| {},
            Box::new(move |f| {
                if f.state_tag == 0 {
                    match ch.poll_recv(f.id) {
                        Ok(Some(v)) => {
                            let _ = f.write_u64(FrameRef::new(0, 0), v);
                            f.state_tag = 1;
                        }
                        Ok(None) => return TaskPoll::Pending,
                        Err(TaskError::ChannelClosed) => return TaskPoll::Completed,
                        Err(_) => return TaskPoll::Cancelled,
                    }
                }
                if !acc.poll_acquire(f.id) {
                    return TaskPoll::Pending;
                }
                let v = f.read_u64(FrameRef::new(0, 0)).unwrap_or(0);
                let _ = acc.with_owner(f.id, |(cnt, sum, xor)| {
                    *cnt += 1;
                    *sum = sum.wrapping_add(v);
                    *xor ^= v;
                });
                let _ = acc.release(f.id);
                ops.fetch_add(2, Ordering::Relaxed);
                f.state_tag = 0;
                TaskPoll::Yielded
            }),
        );
    }

    scope.join_all()?;
    let (want_sum, want_xor) = (0..items).fold((0u64, 0u64), |(s, x), i| {
        let v = item_token(trial, i);
        (s.wrapping_add(v), x ^ v)
    });
    let (cnt, sum, xor) = acc.inspect(|&t| t);
    assert_eq!(cnt, items, "trial {trial}: lost or duplicated channel item");
    assert_eq!(sum, want_sum, "trial {trial}: sum mismatch");
    assert_eq!(xor, want_xor, "trial {trial}: xor mismatch");
    Ok(ops.load(Ordering::Relaxed))
}

fn run_fuzz_cancel_non_stranding(
    pool: &TaskPool,
    deterministic: bool,
    rng: &mut XorShift64,
    trial: u64,
) -> Result<usize, TaskError> {
    let ctx = pool.ctx();
    let ch: Arc<Chan<u64>> =
        Chan::with_runtime(1, "cancel_ch", ctx.waker(), Some(ctx.wait_graph()), None)?;
    let lk = Lock::new(0u64, "cancel_lk", Some(ctx.waker()), Some(ctx.wait_graph()), None);
    let gate: Arc<Chan<u64>> =
        Chan::with_runtime(1, "gate", ctx.waker(), Some(ctx.wait_graph()), None)?;
    let holder_scope = pool.scope();
    let mut cancel_scope = pool.scope();
    let mut surv_scope = pool.scope();

    let held = Arc::new(AtomicBool::new(false));
    let held_tx = Arc::clone(&held);
    let lk_h = Arc::clone(&lk);
    let gate_h = Arc::clone(&gate);
    let th = holder_scope.spawn(
        0,
        |_| {},
        Box::new(move |f| {
            if f.state_tag == 0 {
                if !lk_h.poll_acquire(f.id) {
                    return TaskPoll::Pending;
                }
                held_tx.store(true, Ordering::Release);
                f.state_tag = 1;
            }
            match gate_h.poll_recv(f.id) {
                Ok(None) => TaskPoll::Pending,
                _ => {
                    let _ = lk_h.release(f.id);
                    TaskPoll::Completed
                }
            }
        }),
    );

    if deterministic {
        let _ = pool.step_specific(th);
    } else {
        while !held.load(Ordering::Acquire) {
            thread::yield_now();
        }
    }

    let use_chan = (rng.next() & 1) == 0;
    let unwind = Arc::new(Mutex::new(Vec::<u32>::new()));
    let c_polled = Arc::new(AtomicBool::new(false));
    let s_polled = Arc::new(AtomicBool::new(false));
    let s_got = Arc::new(AtomicU64::new(0));

    let tc = {
        let ch = Arc::clone(&ch);
        let lk = Arc::clone(&lk);
        let unwind = Arc::clone(&unwind);
        let c_polled = Arc::clone(&c_polled);
        cancel_scope.spawn(
            0,
            move |f| {
                for slot in [10u32, 20u32, 30u32] {
                    let u = Arc::clone(&unwind);
                    f.register_on_cancel(
                        slot,
                        "res",
                        Box::new(move |_| {
                            if let Ok(mut g) = u.lock() {
                                g.push(slot);
                            }
                        }),
                    );
                }
            },
            Box::new(move |f| {
                let pending = if use_chan {
                    matches!(ch.poll_recv(f.id), Ok(None))
                } else {
                    !lk.poll_acquire(f.id)
                };
                c_polled.store(true, Ordering::Release);
                if pending {
                    TaskPoll::Pending
                } else {
                    if !use_chan {
                        let _ = lk.release(f.id);
                    }
                    TaskPoll::Completed
                }
            }),
        )
    };

    let want_val = item_token(trial, 99);
    let ts = {
        let ch = Arc::clone(&ch);
        let lk = Arc::clone(&lk);
        let s_polled = Arc::clone(&s_polled);
        let s_got = Arc::clone(&s_got);
        surv_scope.spawn(
            0,
            |_| {},
            Box::new(move |f| {
                if use_chan {
                    let r = ch.poll_recv(f.id);
                    s_polled.store(true, Ordering::Release);
                    match r {
                        Ok(Some(v)) => {
                            s_got.store(v, Ordering::Release);
                            TaskPoll::Completed
                        }
                        Ok(None) => TaskPoll::Pending,
                        Err(_) => TaskPoll::Cancelled,
                    }
                } else {
                    let got = lk.poll_acquire(f.id);
                    s_polled.store(true, Ordering::Release);
                    if got {
                        s_got.store(want_val, Ordering::Release);
                        let _ = lk.release(f.id);
                        TaskPoll::Completed
                    } else {
                        TaskPoll::Pending
                    }
                }
            }),
        )
    };

    if deterministic {
        let _ = pool.step_specific(tc);
        let _ = pool.step_specific(ts);
    } else {
        while !c_polled.load(Ordering::Acquire) || !s_polled.load(Ordering::Acquire) {
            thread::yield_now();
        }
    }

    cancel_scope.cancel_all();
    cancel_scope.join_all()?;
    let log = unwind.lock().map(|g| g.clone()).unwrap_or_default();
    assert_eq!(log.as_slice(), &[30, 20, 10], "trial {trial}: LIFO unwind");

    if use_chan {
        let _ = ch.poll_send(TaskId(0), want_val)?;
    }
    gate.close(None);
    let mut holder_scope = holder_scope;
    holder_scope.join_all()?;
    surv_scope.join_all()?;
    assert_eq!(
        s_got.load(Ordering::Acquire),
        want_val,
        "trial {trial}: survivor waiter stranded (use_chan={use_chan})"
    );
    Ok(6)
}

#[test]
fn concurrent_rust_fuzz_50k_ops() -> Result<(), Box<dyn std::error::Error>> {
    let mut rng = XorShift64(FUZZ_SEED);
    let thread_counts = [0usize, 1, 2, 4, 8];
    let mut total_ops = 0usize;
    let mut trials = 0u64;
    let mut cancel_trials = 0usize;
    let mut mpmc_trials = 0usize;

    let mut pool = TaskPool::new(ScheduleMode::Deterministic, None);
    let mut deterministic = true;
    let t0 = Instant::now();

    while total_ops < FUZZ_TARGET_OPS {
        if trials % 250 == 0 && trials > 0 {
            let t = thread_counts[((trials / 250) as usize) % thread_counts.len()];
            deterministic = t == 0;
            pool = if deterministic {
                TaskPool::new(ScheduleMode::Deterministic, None)
            } else {
                TaskPool::new(ScheduleMode::WorkStealing { threads: t }, None)
            };
        }
        let pick = rng.next() % 10;
        if pick < 7 {
            total_ops += run_fuzz_mpmc_pipeline(&pool, &mut rng, trials)?;
            mpmc_trials += 1;
        } else {
            total_ops += run_fuzz_cancel_non_stranding(&pool, deterministic, &mut rng, trials)?;
            cancel_trials += 1;
        }
        trials += 1;
    }

    eprintln!(
        "[rust-fuzz] PASS {total_ops} ops across {trials} trials in {:.2}s \
         (seed=0x{FUZZ_SEED:016x}, mpmc_pipe={mpmc_trials}, cancel_non_strand={cancel_trials})",
        t0.elapsed().as_secs_f64()
    );
    assert!(total_ops >= FUZZ_TARGET_OPS);
    Ok(())
}
