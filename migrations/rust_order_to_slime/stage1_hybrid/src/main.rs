//! Independent native Rust W5 Order Service (std + system libsqlite3, zero crates).
//! Architecture mirrors Slime Native W5 and Node reference: one nonblocking poll()
//! HTTP thread + one serialized SQLite WAL+FULL writer thread over a bounded queue.

mod db;
mod http;
mod slime_policy;
mod validate;

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::raw::{c_int, c_short, c_void};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use db::{run_writer, FaultMode, JobKind, WriterJob, WriterReply};
use http::{encode_error, encode_response, find_header_end, parse_head, route, HeadError, HttpTarget, MAX_HEADER_BYTES};
use validate::parse_import;

const SIGINT: c_int = 2;
const SIGPIPE: c_int = 13;
const SIGTERM: c_int = 15;
const SIG_IGN: usize = 1;
const MAX_REQUESTS_PER_CONN: u32 = 256;
const CONN_LIFETIME: Duration = Duration::from_secs(30);
const LINGER_TIMEOUT: Duration = Duration::from_millis(500);

const POLLIN: c_short = 0x0001;
const POLLOUT: c_short = 0x0004;
const POLLERR: c_short = 0x0008;
const POLLHUP: c_short = 0x0010;
const POLLNVAL: c_short = 0x0020;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static WAKE_WR_FD: AtomicI32 = AtomicI32::new(-1);

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

extern "C" {
    fn signal(sig: c_int, handler: usize) -> usize;
    fn listen(sockfd: c_int, backlog: c_int) -> c_int;
    fn poll(fds: *mut PollFd, nfds: usize, timeout: c_int) -> c_int;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
}

extern "C" fn on_shutdown_signal(_: c_int) {
    SHUTDOWN.store(true, Ordering::SeqCst);
    let fd = WAKE_WR_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte = 1u8;
        unsafe {
            let _ = write(fd, (&byte as *const u8).cast(), 1);
        }
    }
}

struct Config {
    db: String,
    port: u16,
    capacity: usize,
    max_connections: usize,
    timeout: Duration,
    busy_timeout_ms: c_int,
    fault: FaultMode,
}

fn parse_args() -> Result<Config, String> {
    let mut db = std::env::var("SLIME_W5_DB").ok().filter(|s| !s.is_empty());
    let mut port: u16 = std::env::var("SLIME_W5_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut capacity = 64usize;
    let mut max_connections = 128usize;
    let mut timeout_ms = 2000u64;
    let mut busy_timeout_ms: c_int = 50;
    let mut fault = FaultMode::parse(&std::env::var("SLIME_W5_FAULT").unwrap_or_default())?;

    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let val = args.next().ok_or_else(|| format!("missing value for {}", flag))?;
        match flag.as_str() {
            "--db" => db = Some(val),
            "--port" => port = val.parse().map_err(|_| format!("invalid --port: {}", val))?,
            "--capacity" => {
                capacity = val.parse().map_err(|_| format!("invalid --capacity: {}", val))?;
                if capacity == 0 || capacity > 1024 {
                    return Err("--capacity must be in 1..=1024".to_string());
                }
            }
            "--max-connections" => {
                max_connections = val.parse().map_err(|_| format!("invalid --max-connections: {}", val))?;
                if max_connections == 0 || max_connections > 1024 {
                    return Err("--max-connections must be in 1..=1024".to_string());
                }
            }
            "--timeout-ms" => {
                timeout_ms = val.parse().map_err(|_| format!("invalid --timeout-ms: {}", val))?;
                if timeout_ms == 0 || timeout_ms > 30_000 {
                    return Err("--timeout-ms must be in 1..=30000".to_string());
                }
            }
            "--busy-timeout-ms" => {
                busy_timeout_ms = val.parse().map_err(|_| format!("invalid --busy-timeout-ms: {}", val))?;
                if !(0..=5000).contains(&busy_timeout_ms) {
                    return Err("--busy-timeout-ms must be in 0..=5000".to_string());
                }
            }
            "--fault" => fault = FaultMode::parse(&val)?,
            "--wasm" => {}
            _ => return Err(format!("unknown flag: {}", flag)),
        }
    }

    Ok(Config {
        db: db.ok_or_else(|| "missing --db".to_string())?,
        port,
        capacity,
        max_connections,
        timeout: Duration::from_millis(timeout_ms),
        busy_timeout_ms,
        fault,
    })
}

enum ConnPhase {
    ReadHead { started_at: Instant, has_bytes: bool },
    ReadBody { header_end: usize, content_length: usize, keep_alive: bool, deadline: Instant },
    WaitWriter { job_slot: usize, deadline: Instant },
    Write { buf: Vec<u8>, pos: usize, close_after: bool, deadline: Instant },
    LingerClose { deadline: Instant },
}

struct Conn {
    stream: TcpStream,
    gen: u64,
    in_buf: Vec<u8>,
    req_count: u32,
    life_deadline: Instant,
    phase: ConnPhase,
}

impl Conn {
    fn new(stream: TcpStream, gen: u64, now: Instant) -> Self {
        Self {
            stream,
            gen,
            in_buf: Vec::with_capacity(512),
            req_count: 0,
            life_deadline: now + CONN_LIFETIME,
            phase: ConnPhase::ReadHead { started_at: now, has_bytes: false },
        }
    }

    fn reply_now(&mut self, status: u16, body: &str, keep_alive: bool, now: Instant, timeout: Duration) {
        let (buf, close_after) = encode_response(status, body, keep_alive);
        self.phase = ConnPhase::Write { buf, pos: 0, close_after, deadline: now + timeout };
    }
}

struct JobPool {
    busy: Vec<bool>,
    in_flight: usize,
    cancel: Arc<Vec<AtomicBool>>,
}

impl JobPool {
    fn new(capacity: usize) -> Self {
        let cancel = (0..capacity).map(|_| AtomicBool::new(false)).collect();
        Self { busy: vec![false; capacity], in_flight: 0, cancel: Arc::new(cancel) }
    }

    fn alloc(&mut self) -> Option<usize> {
        let slot = self.busy.iter().position(|b| !*b)?;
        self.busy[slot] = true;
        self.cancel[slot].store(false, Ordering::Release);
        self.in_flight += 1;
        Some(slot)
    }

    fn cancel_slot(&self, slot: usize) {
        self.cancel[slot].store(true, Ordering::Release);
    }

    fn free(&mut self, slot: usize) {
        if self.busy[slot] {
            self.busy[slot] = false;
            self.in_flight -= 1;
        }
    }
}

fn drain_wake(wake_rd: &mut UnixStream) {
    let mut buf = [0u8; 64];
    loop {
        match wake_rd.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn main() {
    if let Err(err) = slime_policy::init() {
        eprintln!("rust_order: {}", err);
        std::process::exit(2);
    }
    let cfg = match parse_args() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("rust_order: {}", err);
            std::process::exit(2);
        }
    };

    unsafe {
        signal(SIGPIPE, SIG_IGN);
        signal(SIGINT, on_shutdown_signal as *const () as usize);
        signal(SIGTERM, on_shutdown_signal as *const () as usize);
    }

    let (mut wake_rd, wake_wr) = match UnixStream::pair() {
        Ok(p) => p,
        Err(err) => {
            eprintln!("rust_order wake pair failed: {}", err);
            std::process::exit(1);
        }
    };
    let _ = wake_rd.set_nonblocking(true);
    let _ = wake_wr.set_nonblocking(true);
    let wake_wr_arc = Arc::new(wake_wr);
    WAKE_WR_FD.store(wake_wr_arc.as_raw_fd(), Ordering::Relaxed);
    let wake_fn: Arc<dyn Fn() + Send + Sync> = {
        let fd = wake_wr_arc.as_raw_fd();
        Arc::new(move || {
            let byte = 1u8;
            unsafe {
                let _ = write(fd, (&byte as *const u8).cast(), 1);
            }
        })
    };

    let mut jobs = JobPool::new(cfg.capacity);
    let (job_tx, job_rx): (SyncSender<WriterJob>, Receiver<WriterJob>) = mpsc::sync_channel(cfg.capacity);
    let (reply_tx, reply_rx): (mpsc::Sender<WriterReply>, Receiver<WriterReply>) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();

    let writer_handle = {
        let db_path = cfg.db.clone();
        let fault = cfg.fault;
        let busy_ms = cfg.busy_timeout_ms;
        let cap = cfg.capacity;
        let cancel = Arc::clone(&jobs.cancel);
        thread::spawn(move || {
            run_writer(db_path, fault, busy_ms, cap, job_rx, reply_tx, ready_tx, cancel, wake_fn);
        })
    };

    match ready_rx.recv() {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            eprintln!("rust_order db init failed: {}", err);
            let _ = writer_handle.join();
            std::process::exit(1);
        }
        Err(_) => {
            eprintln!("rust_order writer exited during startup");
            let _ = writer_handle.join();
            std::process::exit(1);
        }
    }

    let listener = match TcpListener::bind(("127.0.0.1", cfg.port)) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("rust_order bind failed: {}", err);
            let _ = job_tx.send(WriterJob {
                kind: JobKind::Shutdown,
                conn_slot: 0,
                conn_gen: 0,
                job_slot: 0,
                deadline: Instant::now(),
                keep_alive: false,
            });
            let _ = writer_handle.join();
            std::process::exit(1);
        }
    };
    unsafe {
        let _ = listen(listener.as_raw_fd(), 256);
    }
    let bound_port = listener.local_addr().expect("local_addr").port();
    let _ = listener.set_nonblocking(true);

    {
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{}", bound_port);
        let _ = out.flush();
    }

    let mut slots: Vec<Option<Conn>> = (0..cfg.max_connections).map(|_| None).collect();
    let mut live_conns = 0usize;
    let mut next_gen = 1u64;
    let mut poll_fds: Vec<PollFd> = Vec::with_capacity(cfg.max_connections + 2);
    let mut poll_slots: Vec<usize> = Vec::with_capacity(cfg.max_connections);
    let mut read_scratch = [0u8; 4096];

    loop {
        let shutting_down = SHUTDOWN.load(Ordering::SeqCst);
        let now = Instant::now();

        // 1. Drain completed writer replies.
        while let Ok(rep) = reply_rx.try_recv() {
            jobs.free(rep.job_slot);
            if let Some(conn) = slots[rep.conn_slot].as_mut() {
                if conn.gen == rep.conn_gen {
                    if let ConnPhase::WaitWriter { .. } = conn.phase {
                        let force_close = shutting_down
                            || conn.req_count >= MAX_REQUESTS_PER_CONN
                            || now >= conn.life_deadline;
                        conn.reply_now(rep.status, &rep.body, rep.keep_alive && !force_close, now, cfg.timeout);
                    }
                }
            }
        }

        // 2. Enforce timeouts and shutdown admission cutoff.
        for slot in &mut slots {
            let mut drop_conn = false;
            if let Some(conn) = slot.as_mut() {
                match conn.phase {
                    ConnPhase::ReadHead { started_at, has_bytes } => {
                        if shutting_down || now >= conn.life_deadline {
                            drop_conn = true;
                        } else if now.saturating_duration_since(started_at) >= cfg.timeout {
                            if has_bytes {
                                conn.reply_now(504, &encode_error("deadline"), false, now, cfg.timeout);
                            } else {
                                drop_conn = true;
                            }
                        }
                    }
                    ConnPhase::ReadBody { deadline, .. } => {
                        if shutting_down {
                            drop_conn = true;
                        } else if now >= deadline {
                            conn.reply_now(504, &encode_error("deadline"), false, now, cfg.timeout);
                        }
                    }
                    ConnPhase::WaitWriter { job_slot, deadline } => {
                        if now >= deadline {
                            jobs.cancel_slot(job_slot);
                            conn.reply_now(504, &encode_error("deadline"), false, now, cfg.timeout);
                        }
                    }
                    ConnPhase::Write { deadline, .. } | ConnPhase::LingerClose { deadline } => {
                        if now >= deadline {
                            drop_conn = true;
                        }
                    }
                }
            }
            if drop_conn {
                *slot = None;
                live_conns -= 1;
            }
        }

        if shutting_down && live_conns == 0 && jobs.in_flight == 0 {
            break;
        }

        // 3. Build poll() set.
        poll_fds.clear();
        poll_slots.clear();
        poll_fds.push(PollFd { fd: wake_rd.as_raw_fd(), events: POLLIN, revents: 0 });
        let watch_accept = !shutting_down && live_conns < cfg.max_connections;
        if watch_accept {
            poll_fds.push(PollFd { fd: listener.as_raw_fd(), events: POLLIN, revents: 0 });
        }
        for (idx, conn_opt) in slots.iter().enumerate() {
            let Some(conn) = conn_opt.as_ref() else {
                continue;
            };
            let events = match conn.phase {
                ConnPhase::ReadHead { .. } | ConnPhase::ReadBody { .. } | ConnPhase::LingerClose { .. } => POLLIN,
                ConnPhase::WaitWriter { .. } => POLLERR | POLLHUP,
                ConnPhase::Write { .. } => POLLOUT,
            };
            poll_fds.push(PollFd { fd: conn.stream.as_raw_fd(), events, revents: 0 });
            poll_slots.push(idx);
        }

        let wait_ms = next_timeout_ms(&slots, now, cfg.timeout, shutting_down);
        let rc = unsafe { poll(poll_fds.as_mut_ptr(), poll_fds.len(), wait_ms) };
        if rc < 0 {
            continue;
        }

        let now = Instant::now();
        if poll_fds[0].revents != 0 {
            drain_wake(&mut wake_rd);
        }

        let first_conn_poll = if watch_accept { 2 } else { 1 };
        if watch_accept && (poll_fds[1].revents & POLLIN) != 0 {
            while live_conns < cfg.max_connections && !SHUTDOWN.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(true);
                        let _ = stream.set_nodelay(true);
                        if let Some(pos) = slots.iter().position(Option::is_none) {
                            slots[pos] = Some(Conn::new(stream, next_gen, now));
                            next_gen += 1;
                            live_conns += 1;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
        }

        // 4. Advance ready connections.
        for (i, &slot_idx) in poll_slots.iter().enumerate() {
            let revents = poll_fds[first_conn_poll + i].revents;
            if revents == 0 {
                continue;
            }
            let Some(conn) = slots[slot_idx].as_mut() else {
                continue;
            };
            let drop_conn = advance_conn(
                conn,
                slot_idx,
                revents,
                now,
                cfg.timeout,
                &mut read_scratch,
                &mut jobs,
                &job_tx,
                shutting_down,
            );
            if drop_conn {
                slots[slot_idx] = None;
                live_conns -= 1;
            }
        }
    }

    WAKE_WR_FD.store(-1, Ordering::Relaxed);
    let _ = job_tx.send(WriterJob {
        kind: JobKind::Shutdown,
        conn_slot: 0,
        conn_gen: 0,
        job_slot: 0,
        deadline: Instant::now(),
        keep_alive: false,
    });
    let _ = writer_handle.join();
    slime_policy::log_summary();
}

fn next_timeout_ms(slots: &[Option<Conn>], now: Instant, timeout: Duration, shutting_down: bool) -> c_int {
    let mut min_dur = if shutting_down { Duration::from_millis(5) } else { Duration::from_millis(50) };
    for conn in slots.iter().flatten() {
        let dl = match conn.phase {
            ConnPhase::ReadHead { started_at, .. } => (started_at + timeout).min(conn.life_deadline),
            ConnPhase::ReadBody { deadline, .. }
            | ConnPhase::WaitWriter { deadline, .. }
            | ConnPhase::Write { deadline, .. }
            | ConnPhase::LingerClose { deadline } => deadline,
        };
        let rem = dl.saturating_duration_since(now);
        if rem < min_dur {
            min_dur = rem;
        }
    }
    min_dur.as_millis().clamp(1, 50) as c_int
}

#[allow(clippy::too_many_arguments)]
fn advance_conn(
    conn: &mut Conn,
    slot_idx: usize,
    revents: c_short,
    now: Instant,
    timeout: Duration,
    scratch: &mut [u8],
    jobs: &mut JobPool,
    job_tx: &SyncSender<WriterJob>,
    shutting_down: bool,
) -> bool {
    if (revents & POLLNVAL) != 0 {
        if let ConnPhase::WaitWriter { job_slot, .. } = conn.phase {
            jobs.cancel_slot(job_slot);
        }
        return true;
    }

    match &mut conn.phase {
        ConnPhase::WaitWriter { job_slot, .. } => {
            if (revents & (POLLERR | POLLHUP)) != 0 {
                jobs.cancel_slot(*job_slot);
                return true;
            }
            false
        }
        ConnPhase::LingerClose { .. } => {
            loop {
                match conn.stream.read(scratch) {
                    Ok(0) => return true,
                    Ok(_) => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return false,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return true,
                }
            }
        }
        ConnPhase::ReadHead { started_at, has_bytes } => {
            if !read_into(&mut conn.stream, &mut conn.in_buf, scratch, MAX_HEADER_BYTES + 1) {
                return true;
            }
            if !conn.in_buf.is_empty() && !*has_bytes {
                *started_at = now;
                *has_bytes = true;
            }
            let Some(header_end) = find_header_end(&conn.in_buf) else {
                if conn.in_buf.len() > MAX_HEADER_BYTES {
                    conn.reply_now(431, &encode_error("header_too_large"), false, now, timeout);
                }
                return false;
            };
            if header_end > MAX_HEADER_BYTES {
                conn.reply_now(431, &encode_error("header_too_large"), false, now, timeout);
                return false;
            }
            let deadline = *started_at + timeout;
            let parsed = match parse_head(&conn.in_buf[..header_end]) {
                Ok(p) => p,
                Err(HeadError::Status(status, code)) => {
                    conn.reply_now(status, &encode_error(code), false, now, timeout);
                    return false;
                }
            };
            let content_length = parsed.content_length;
            let keep_alive = parsed.keep_alive && !shutting_down;
            conn.phase = ConnPhase::ReadBody { header_end, content_length, keep_alive, deadline };
            try_finish_request(conn, slot_idx, now, timeout, jobs, job_tx, shutting_down)
        }
        ConnPhase::ReadBody { .. } => {
            if !read_into(&mut conn.stream, &mut conn.in_buf, scratch, MAX_HEADER_BYTES + 16384 + 1) {
                return true;
            }
            try_finish_request(conn, slot_idx, now, timeout, jobs, job_tx, shutting_down)
        }
        ConnPhase::Write { buf, pos, close_after, .. } => {
            while *pos < buf.len() {
                match conn.stream.write(&buf[*pos..]) {
                    Ok(0) => return true,
                    Ok(n) => *pos += n,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return false,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return true,
                }
            }
            if *close_after || shutting_down || now >= conn.life_deadline || conn.req_count >= MAX_REQUESTS_PER_CONN {
                let _ = conn.stream.shutdown(Shutdown::Write);
                conn.phase = ConnPhase::LingerClose { deadline: now + LINGER_TIMEOUT };
                return false;
            }
            conn.in_buf.clear();
            conn.phase = ConnPhase::ReadHead { started_at: now, has_bytes: false };
            false
        }
    }
}

fn read_into(stream: &mut TcpStream, dest: &mut Vec<u8>, scratch: &mut [u8], cap: usize) -> bool {
    loop {
        if dest.len() >= cap {
            return true;
        }
        let max_read = scratch.len().min(cap - dest.len());
        match stream.read(&mut scratch[..max_read]) {
            Ok(0) => return false,
            Ok(n) => dest.extend_from_slice(&scratch[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return true,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
}

fn try_finish_request(
    conn: &mut Conn,
    slot_idx: usize,
    now: Instant,
    timeout: Duration,
    jobs: &mut JobPool,
    job_tx: &SyncSender<WriterJob>,
    shutting_down: bool,
) -> bool {
    let ConnPhase::ReadBody { header_end, content_length, keep_alive, deadline } = conn.phase else {
        return false;
    };
    if conn.in_buf.len() - header_end < content_length {
        return false;
    }
    let parsed = match parse_head(&conn.in_buf[..header_end]) {
        Ok(p) => p,
        Err(HeadError::Status(status, code)) => {
            conn.reply_now(status, &encode_error(code), false, now, timeout);
            return false;
        }
    };
    let body = &conn.in_buf[header_end..header_end + content_length];
    conn.req_count += 1;
    let eff_keep = keep_alive && !shutting_down && conn.req_count < MAX_REQUESTS_PER_CONN;

    let job_kind = match route(parsed.method, parsed.path) {
        Some(HttpTarget::Health) => {
            conn.reply_now(200, "{\"ok\":true}", eff_keep, now, timeout);
            return false;
        }
        Some(HttpTarget::Order(id)) => JobKind::GetOrder(id.to_string()),
        Some(HttpTarget::Request(id)) => JobKind::GetRequest(id.to_string()),
        Some(HttpTarget::Import) => match parse_import(body) {
            Ok(payload) => JobKind::Import(payload),
            Err((status, code)) => {
                conn.reply_now(status, &encode_error(code), false, now, timeout);
                return false;
            }
        },
        None => {
            conn.reply_now(404, &encode_error("not_found"), false, now, timeout);
            return false;
        }
    };

    let Some(job_slot) = jobs.alloc() else {
        conn.reply_now(429, &encode_error("queue_full"), false, now, timeout);
        return false;
    };

    let job = WriterJob {
        kind: job_kind,
        conn_slot: slot_idx,
        conn_gen: conn.gen,
        job_slot,
        deadline,
        keep_alive: eff_keep,
    };
    match job_tx.try_send(job) {
        Ok(()) => {
            conn.phase = ConnPhase::WaitWriter { job_slot, deadline };
        }
        Err(TrySendError::Full(_)) => {
            jobs.free(job_slot);
            conn.reply_now(429, &encode_error("queue_full"), false, now, timeout);
        }
        Err(TrySendError::Disconnected(_)) => {
            jobs.free(job_slot);
            conn.reply_now(503, &encode_error("storage_unavailable"), false, now, timeout);
        }
    }
    false
}
