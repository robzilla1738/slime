//! Four realistic multicore workloads exercised with recording OFF vs ON.

use crate::recorder::{fast_hash64, fnv1a64, CapId, EventKind, LamportClock, RingStats, TaskRing};
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Workload output combining elapsed time, correctness checksum, and recorder volume.
#[derive(Debug, Clone, Copy)]
pub struct WorkloadResult {
    /// Wall-clock duration measured around the workload body.
    pub elapsed: Duration,
    /// Deterministic checksum that must match identically between OFF and ON runs.
    pub checksum: u64,
    /// Aggregate lock-free ring counters (zeroed when recording is OFF).
    pub ring: RingStats,
}

/// Shared fixtures pre-created outside timed regions.
pub struct Fixtures {
    /// Temp directory containing JSONL logs for the scanner workload.
    pub jsonl_dir: PathBuf,
    /// Number of JSONL files generated inside `jsonl_dir`.
    pub jsonl_files: usize,
    /// Reusable per-thread rings for the 8-thread MPMC pipeline and 4-thread workloads.
    pub rings: Vec<TaskRing>,
}

impl Fixtures {
    /// Creates temp JSONL fixtures and pre-allocates an 8-ring (64 MiB total) recorder pool.
    pub fn new(base_dir: &Path) -> io::Result<Self> {
        let jsonl_dir = base_dir.join("slime_t04_jsonl");
        let _ = fs::remove_dir_all(&jsonl_dir);
        fs::create_dir_all(&jsonl_dir)?;
        let jsonl_files = 16usize;
        for f in 0..jsonl_files {
            let mut buf = String::with_capacity(220_000);
            for row in 0..3200usize {
                let id = f * 10_000 + row;
                let latency = 20 + ((id * 37) % 980);
                let ok = if id % 19 == 0 { "false" } else { "true" };
                let level = if ok == "true" { "info" } else { "error" };
                buf.push_str(&format!(
                    "{{\"id\":{id},\"level\":\"{level}\",\"latency_us\":{latency},\"ok\":{ok}}}\n"
                ));
            }
            fs::write(jsonl_dir.join(format!("shard_{f:02}.jsonl")), buf)?;
        }
        // 8 rings * 8 MiB = 64 MiB total ring budget, matching T14's default dev ring.
        let rings = (0..8)
            .map(|id| TaskRing::new(id, 8 * 1024 * 1024))
            .collect();
        Ok(Self {
            jsonl_dir,
            jsonl_files,
            rings,
        })
    }

    /// Removes temporary JSONL fixtures created on disk.
    pub fn cleanup(&self) {
        let _ = fs::remove_dir_all(&self.jsonl_dir);
    }
}

/// Workload 1: 4-thread loopback TCP echo server paired with 4 pipelined clients.
pub fn run_tcp_echo<const RECORD: bool>(rings: &mut [TaskRing]) -> io::Result<WorkloadResult> {
    const WORKERS: usize = 4;
    const REQUESTS_PER_WORKER: usize = 1200;
    const MSG_LEN: usize = 64;

    let mut listeners = Vec::with_capacity(WORKERS);
    let mut addrs = Vec::with_capacity(WORKERS);
    for _ in 0..WORKERS {
        let l = TcpListener::bind("127.0.0.1:0")?;
        addrs.push(l.local_addr()?);
        listeners.push(l);
    }
    let start = Arc::new(Barrier::new(WORKERS * 2 + 1));
    let mut ring_slice: Vec<Option<TaskRing>> = rings.iter_mut().take(WORKERS).map(|r| {
        r.reset();
        Some(std::mem::replace(r, TaskRing::new(r.task_id(), 4096)))
    }).collect();

    let mut server_handles = Vec::with_capacity(WORKERS);
    for (w, listener) in listeners.into_iter().enumerate() {
        let mut ring = ring_slice[w].take().expect("ring slot populated");
        let barrier = Arc::clone(&start);
        server_handles.push(thread::spawn(move || -> io::Result<(u64, TaskRing)> {
            let (mut stream, _) = listener.accept()?;
            stream.set_nodelay(true)?;
            barrier.wait();
            let mut buf = [0u8; MSG_LEN];
            let mut acc = 0u64;
            for req in 0..REQUESTS_PER_WORKER {
                stream.read_exact(&mut buf)?;
                if RECORD {
                    ring.record_bytes(
                        0,
                        EventKind::CapCall,
                        CapId::Net,
                        1, // Net.read
                        MSG_LEN as u64,
                        &buf,
                    );
                }
                let word = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                acc = acc.wrapping_add(word.wrapping_add(req as u64));
                stream.write_all(&buf)?;
                if RECORD {
                    ring.record_compact(0, EventKind::CapCall, CapId::Net as u16, 2, MSG_LEN as u64, 0);
                }
            }
            Ok((acc, ring))
        }));
    }

    let mut client_handles = Vec::with_capacity(WORKERS);
    for (w, addr) in addrs.into_iter().enumerate() {
        let barrier = Arc::clone(&start);
        client_handles.push(thread::spawn(move || -> io::Result<()> {
            let mut stream = TcpStream::connect(addr)?;
            stream.set_nodelay(true)?;
            barrier.wait();
            let mut buf = [0u8; MSG_LEN];
            for req in 0..REQUESTS_PER_WORKER {
                let seed = ((w as u64) << 32) | (req as u64);
                buf[..8].copy_from_slice(&seed.to_le_bytes());
                buf[8..16].copy_from_slice(&seed.rotate_left(17).to_le_bytes());
                stream.write_all(&buf)?;
                stream.read_exact(&mut buf)?;
            }
            Ok(())
        }));
    }

    let t0 = Instant::now();
    start.wait();
    let mut checksum = 0u64;
    let mut stats = RingStats::default();
    for (w, h) in server_handles.into_iter().enumerate() {
        let (acc, ring) = h.join().expect("server thread panicked")?;
        checksum ^= acc;
        if RECORD {
            stats.merge(ring.stats());
        }
        rings[w] = ring;
    }
    for h in client_handles {
        h.join().expect("client thread panicked")?;
    }
    Ok(WorkloadResult {
        elapsed: t0.elapsed(),
        checksum,
        ring: stats,
    })
}

struct BoundedMpmc {
    inner: Mutex<MpmcState>,
    not_full: Condvar,
    not_empty: Condvar,
}

struct MpmcState {
    buf: VecDeque<u64>,
    cap: usize,
    next_ticket: u64,
}

impl BoundedMpmc {
    fn new(cap: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(MpmcState {
                buf: VecDeque::with_capacity(cap),
                cap,
                next_ticket: 1,
            }),
            not_full: Condvar::new(),
            not_empty: Condvar::new(),
        })
    }

    fn send<const RECORD: bool>(&self, val: u64) -> u64 {
        let mut guard = self.inner.lock().expect("mpmc mutex poisoned");
        while guard.buf.len() >= guard.cap {
            guard = self.not_full.wait(guard).expect("mpmc condvar poisoned");
        }
        guard.buf.push_back(val);
        let ticket = if RECORD {
            let t = guard.next_ticket;
            guard.next_ticket = t + 1;
            t
        } else {
            0
        };
        self.not_empty.notify_one();
        ticket
    }

    fn recv<const RECORD: bool>(&self) -> (u64, u64) {
        let mut guard = self.inner.lock().expect("mpmc mutex poisoned");
        loop {
            if let Some(v) = guard.buf.pop_front() {
                let ticket = if RECORD {
                    let t = guard.next_ticket;
                    guard.next_ticket = t + 1;
                    t
                } else {
                    0
                };
                self.not_full.notify_one();
                return (v, ticket);
            }
            guard = self.not_empty.wait(guard).expect("mpmc condvar poisoned");
        }
    }
}

/// Workload 2: 8-thread bounded MPMC channel pipeline (4 producers, 4 consumers).
pub fn run_mpmc_pipeline<const RECORD: bool>(rings: &mut [TaskRing]) -> WorkloadResult {
    run_mpmc_inner::<RECORD, false>(rings)
}

/// Workload 2 (optimized ring): 16-byte compact sync records with batched cursor publish.
pub fn run_mpmc_pipeline_batched<const RECORD: bool>(rings: &mut [TaskRing]) -> WorkloadResult {
    run_mpmc_inner::<RECORD, true>(rings)
}

fn run_mpmc_inner<const RECORD: bool, const BATCHED: bool>(rings: &mut [TaskRing]) -> WorkloadResult {
    const PRODUCERS: usize = 4;
    const CONSUMERS: usize = 4;
    const ITEMS_PER_PRODUCER: u64 = 30_000;

    let chan = BoundedMpmc::new(1024);
    let start = Arc::new(Barrier::new(PRODUCERS + CONSUMERS + 1));

    let mut owned_rings: Vec<TaskRing> = rings
        .iter_mut()
        .take(PRODUCERS + CONSUMERS)
        .map(|r| {
            r.reset();
            std::mem::replace(r, TaskRing::new(r.task_id(), 4096))
        })
        .collect();

    let mut prod_handles = Vec::with_capacity(PRODUCERS);
    for p in 0..PRODUCERS {
        let c = Arc::clone(&chan);
        let b = Arc::clone(&start);
        let mut ring = owned_rings.remove(0);
        prod_handles.push(thread::spawn(move || -> TaskRing {
            b.wait();
            for i in 0..ITEMS_PER_PRODUCER {
                let item = (p as u64) * 1_000_000 + i;
                let ticket = c.send::<RECORD>(item);
                if RECORD {
                    if BATCHED {
                        ring.record_sync_batched(ticket, EventKind::ChanSend, item);
                    } else {
                        ring.record_compact(ticket, EventKind::ChanSend, 0, 1, item, item);
                    }
                }
            }
            if RECORD && BATCHED {
                ring.flush_cursor();
            }
            ring
        }));
    }

    let mut cons_handles = Vec::with_capacity(CONSUMERS);
    for _ in 0..CONSUMERS {
        let c = Arc::clone(&chan);
        let b = Arc::clone(&start);
        let mut ring = owned_rings.remove(0);
        cons_handles.push(thread::spawn(move || -> (u64, TaskRing) {
            b.wait();
            let mut sum = 0u64;
            for _ in 0..ITEMS_PER_PRODUCER {
                let (val, ticket) = c.recv::<RECORD>();
                if RECORD {
                    if BATCHED {
                        ring.record_sync_batched(ticket, EventKind::ChanRecv, val);
                    } else {
                        ring.record_compact(ticket, EventKind::ChanRecv, 0, 2, 0, val);
                    }
                }
                sum = sum.wrapping_add(val.wrapping_mul(31).wrapping_add(7));
            }
            if RECORD && BATCHED {
                ring.flush_cursor();
            }
            (sum, ring)
        }));
    }

    let t0 = Instant::now();
    start.wait();
    let mut stats = RingStats::default();
    let mut idx = 0usize;
    for h in prod_handles {
        let ring = h.join().expect("producer panicked");
        if RECORD {
            stats.merge(ring.stats());
        }
        rings[idx] = ring;
        idx += 1;
    }
    let mut checksum = 0u64;
    for h in cons_handles {
        let (sum, ring) = h.join().expect("consumer panicked");
        checksum = checksum.wrapping_add(sum);
        if RECORD {
            stats.merge(ring.stats());
        }
        rings[idx] = ring;
        idx += 1;
    }
    WorkloadResult {
        elapsed: t0.elapsed(),
        checksum,
        ring: stats,
    }
}

/// Workload 3: 4-thread directory and JSONL log scanner using byte-wise FNV-1a `Fs` digests.
pub fn run_jsonl_scanner<const RECORD: bool>(
    fixtures: &Fixtures,
    rings: &mut [TaskRing],
) -> io::Result<WorkloadResult> {
    run_jsonl_inner::<RECORD, false>(fixtures, rings)
}

/// Workload 3 (optimized hash): 4-lane word-wide `Fs` content digest instead of byte-wise FNV-1a.
pub fn run_jsonl_scanner_fast_hash<const RECORD: bool>(
    fixtures: &Fixtures,
    rings: &mut [TaskRing],
) -> io::Result<WorkloadResult> {
    run_jsonl_inner::<RECORD, true>(fixtures, rings)
}

fn run_jsonl_inner<const RECORD: bool, const FAST_HASH: bool>(
    fixtures: &Fixtures,
    rings: &mut [TaskRing],
) -> io::Result<WorkloadResult> {
    const WORKERS: usize = 4;
    let start = Arc::new(Barrier::new(WORKERS + 1));
    let mut entries: Vec<PathBuf> = fs::read_dir(&fixtures.jsonl_dir)?
        .map(|res| res.map(|e| e.path()))
        .collect::<io::Result<_>>()?;
    entries.sort();

    let mut owned_rings: Vec<TaskRing> = rings
        .iter_mut()
        .take(WORKERS)
        .map(|r| {
            r.reset();
            std::mem::replace(r, TaskRing::new(r.task_id(), 4096))
        })
        .collect();

    let shared_entries = Arc::new(entries);
    let mut handles = Vec::with_capacity(WORKERS);
    for w in 0..WORKERS {
        let files = Arc::clone(&shared_entries);
        let b = Arc::clone(&start);
        let mut ring = owned_rings.remove(0);
        handles.push(thread::spawn(move || -> io::Result<(u64, TaskRing)> {
            b.wait();
            if RECORD {
                ring.record_compact(
                    0,
                    EventKind::CapCall,
                    CapId::Fs as u16,
                    1, // Fs.read_dir
                    files.len() as u64,
                    fnv1a64(b"slime_t04_jsonl"),
                );
            }
            let mut acc = 0u64;
            for (idx, path) in files.iter().enumerate() {
                if idx % WORKERS != w {
                    continue;
                }
                let data = fs::read(path)?;
                if RECORD {
                    // Matches T14's deduplicated-by-hash Fs.read record strategy.
                    let path_hash = fnv1a64(path.to_string_lossy().as_bytes());
                    let body_hash = if FAST_HASH {
                        fast_hash64(&data)
                    } else {
                        fnv1a64(&data)
                    };
                    ring.record_compact(
                        0,
                        EventKind::CapCall,
                        CapId::Fs as u16,
                        2, // Fs.read_file
                        path_hash,
                        body_hash,
                    );
                }
                for line in data.split(|&b| b == b'\n') {
                    if line.is_empty() {
                        continue;
                    }
                    let lat = parse_json_u64(line, b"\"latency_us\":");
                    let ok = parse_json_bool(line, b"\"ok\":");
                    acc = acc.wrapping_add(lat.wrapping_mul(if ok { 1 } else { 3 }));
                }
            }
            Ok((acc, ring))
        }));
    }

    let t0 = Instant::now();
    start.wait();
    let mut checksum = 0u64;
    let mut stats = RingStats::default();
    for (w, h) in handles.into_iter().enumerate() {
        let (acc, ring) = h.join().expect("scanner panicked")?;
        checksum = checksum.wrapping_add(acc);
        if RECORD {
            stats.merge(ring.stats());
        }
        rings[w] = ring;
    }
    Ok(WorkloadResult {
        elapsed: t0.elapsed(),
        checksum,
        ring: stats,
    })
}

/// Workload 4: 4-thread 120 Hz particle arena simulation (16,384 particles, 120 ticks).
pub fn run_particle_sim<const RECORD: bool>(rings: &mut [TaskRing]) -> WorkloadResult {
    const WORKERS: usize = 4;
    const PARTICLES_PER_WORKER: usize = 4096;
    const TICKS: usize = 120;

    let clock = LamportClock::new();
    let barrier = Arc::new(Barrier::new(WORKERS));
    let start = Arc::new(Barrier::new(WORKERS + 1));

    let mut owned_rings: Vec<TaskRing> = rings
        .iter_mut()
        .take(WORKERS)
        .map(|r| {
            r.reset();
            std::mem::replace(r, TaskRing::new(r.task_id(), 4096))
        })
        .collect();

    let mut handles = Vec::with_capacity(WORKERS);
    for w in 0..WORKERS {
        let clk = Arc::clone(&clock);
        let tick_bar = Arc::clone(&barrier);
        let b = Arc::clone(&start);
        let mut ring = owned_rings.remove(0);
        handles.push(thread::spawn(move || -> (u64, TaskRing) {
            let mut px = vec![0.0f32; PARTICLES_PER_WORKER];
            let mut py = vec![0.0f32; PARTICLES_PER_WORKER];
            let mut vx = vec![0.0f32; PARTICLES_PER_WORKER];
            let mut vy = vec![0.0f32; PARTICLES_PER_WORKER];
            let mut rng = 0x9e37_79b9_7f4a_7c15u64 ^ ((w as u64 + 1) * 0xbf58_476d_1ce4_e5b9);
            for i in 0..PARTICLES_PER_WORKER {
                rng = xorshift64(rng);
                px[i] = ((rng & 0xffff) as f32) * (1.0 / 65536.0);
                rng = xorshift64(rng);
                py[i] = ((rng & 0xffff) as f32) * (1.0 / 65536.0);
                vx[i] = (((i * 17 + w * 13) % 100) as f32 - 50.0) * 0.01;
                vy[i] = (((i * 29 + w * 7) % 100) as f32 - 50.0) * 0.01;
            }
            b.wait();
            let dt = 1.0f32 / 120.0;
            let dt_bits = u64::from(dt.to_bits());
            for tick in 0..TICKS {
                rng = xorshift64(rng);
                let input_mask = (tick as u64) & 3;
                if RECORD {
                    ring.record_compact(0, EventKind::CapCall, CapId::Clock as u16, 1, 0, dt_bits);
                    ring.record_compact(0, EventKind::CapCall, CapId::Random as u16, 1, 0, rng);
                    ring.record_compact(
                        0,
                        EventKind::CapCall,
                        CapId::Input as u16,
                        1,
                        tick as u64,
                        input_mask,
                    );
                }
                let jitter = ((rng & 0xff) as f32 - 128.0) * 1.0e-5;
                let wind = if input_mask == 1 { 0.02f32 } else { 0.0 };
                for i in 0..PARTICLES_PER_WORKER {
                    let ax = -0.5 * (px[i] - 0.5) + wind + jitter;
                    let ay = -0.5 * (py[i] - 0.5) - 0.01;
                    vx[i] += ax * dt;
                    vy[i] += ay * dt;
                    px[i] += vx[i] * dt;
                    py[i] += vy[i] * dt;
                    if px[i] < 0.0 || px[i] > 1.0 {
                        vx[i] = -vx[i];
                        px[i] = px[i].clamp(0.0, 1.0);
                    }
                    if py[i] < 0.0 || py[i] > 1.0 {
                        vy[i] = -vy[i];
                        py[i] = py[i].clamp(0.0, 1.0);
                    }
                }
                tick_bar.wait();
                if RECORD {
                    let seq = clk.tick();
                    ring.record_compact(seq, EventKind::SyncTick, 0, 1, tick as u64, 0);
                }
            }
            let mut sum = 0u64;
            for i in 0..PARTICLES_PER_WORKER {
                sum = sum.wrapping_add(u64::from(px[i].to_bits()) ^ u64::from(py[i].to_bits()));
            }
            (sum, ring)
        }));
    }

    let t0 = Instant::now();
    start.wait();
    let mut checksum = 0u64;
    let mut stats = RingStats::default();
    for (w, h) in handles.into_iter().enumerate() {
        let (sum, ring) = h.join().expect("particle worker panicked");
        checksum = checksum.wrapping_add(sum);
        if RECORD {
            stats.merge(ring.stats());
        }
        rings[w] = ring;
    }
    WorkloadResult {
        elapsed: t0.elapsed(),
        checksum,
        ring: stats,
    }
}

#[inline(always)]
fn xorshift64(mut x: u64) -> u64 {
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    x
}

fn parse_json_u64(line: &[u8], key: &[u8]) -> u64 {
    let Some(pos) = find_subslice(line, key) else {
        return 0;
    };
    let mut acc = 0u64;
    for &b in &line[pos + key.len()..] {
        if b.is_ascii_digit() {
            acc = acc * 10 + u64::from(b - b'0');
        } else {
            break;
        }
    }
    acc
}

fn parse_json_bool(line: &[u8], key: &[u8]) -> bool {
    let Some(pos) = find_subslice(line, key) else {
        return false;
    };
    line[pos + key.len()..].starts_with(b"true")
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
