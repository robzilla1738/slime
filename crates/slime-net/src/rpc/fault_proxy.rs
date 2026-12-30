//! Deterministic loopback TCP fault-injection proxy mirroring W05's network fault classes.
//!
//! Sits between independent OS processes (`client <-> service <-> worker`) and injects
//! delay, drop, duplicate, reorder, bit-flip corruption, TCP reset, link flapping,
//! and partition outages at `SRP2` frame granularity.

use std::collections::VecDeque;
use std::io::Write;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::protocol::{read_raw_frame, FrameKind, RpcV2Error};

/// Action returned by an optional response-frame interceptor hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterceptAction {
    /// Forward the response frame normally.
    Forward,
    /// Silently drop the response frame (simulates lost ACK after commit).
    Drop,
    /// Drop the response frame and abruptly reset the client socket.
    DropAndReset,
}

/// Fault classes mirroring W05's simulated network model over real TCP sockets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyFault {
    /// Hold the next outbound frame for `delay_ms`.
    Delay(u64),
    /// Silently drop the next frame.
    Drop,
    /// Transmit the next frame twice back-to-back.
    Duplicate,
    /// Hold frame N and transmit it after frame N+1.
    ReorderNextPair,
    /// Flip one bit inside the next frame's payload body (detected by `SRP2` CRC).
    Corrupt,
    /// Abruptly reset the TCP socket instead of forwarding the next frame.
    Reset,
}

/// Interceptor callback invoked on every upstream response frame before forwarding.
pub type ResponseInterceptor = Arc<dyn Fn(FrameKind, &[u8]) -> InterceptAction + Send + Sync>;

/// Configuration for [`FaultProxy`].
#[derive(Clone, Default)]
pub struct FaultProxyConfig {
    /// Optional scripted request-direction faults applied FIFO to `UnaryRequest`/`StreamOpen`.
    pub request_faults: Vec<ProxyFault>,
    /// Optional scripted response-direction faults applied FIFO to `UnaryResponse`.
    pub response_faults: Vec<ProxyFault>,
    /// Optional interceptor for response frames (e.g. kill worker right after WAL commit).
    pub on_response: Option<ResponseInterceptor>,
    /// When `> 0`, flap connection up/down every `flap_every_n` accepted connections.
    pub flap_every_n: u32,
}

/// Snapshot of faults actually executed by a [`FaultProxy`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FaultStats {
    /// Frames forwarded successfully.
    pub forwarded: u64,
    /// Frames delayed before forwarding.
    pub delayed: u64,
    /// Frames silently dropped.
    pub dropped: u64,
    /// Frames duplicated on the wire.
    pub duplicated: u64,
    /// Frames reordered behind a subsequent frame.
    pub reordered: u64,
    /// Frames corrupted with a single-bit flip.
    pub corrupted: u64,
    /// Connections abruptly reset.
    pub resets: u64,
    /// Connections dropped while partitioned or flapping down.
    pub partition_drops: u64,
}

#[derive(Default)]
struct SharedCounters {
    forwarded: AtomicU64,
    delayed: AtomicU64,
    dropped: AtomicU64,
    duplicated: AtomicU64,
    reordered: AtomicU64,
    corrupted: AtomicU64,
    resets: AtomicU64,
    partition_drops: AtomicU64,
    accepted: AtomicU64,
}

type HeldFrame = (Vec<u8>, TcpStream);

/// Real loopback TCP fault-injection proxy between two independent RPC processes.
pub struct FaultProxy {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    partition_down: Arc<AtomicBool>,
    upstream: Arc<Mutex<SocketAddr>>,
    counters: Arc<SharedCounters>,
    req_faults: Arc<Mutex<VecDeque<ProxyFault>>>,
    resp_faults: Arc<Mutex<VecDeque<ProxyFault>>>,
    reorder_hold: Arc<Mutex<Option<HeldFrame>>>,
    accept_thread: Option<JoinHandle<()>>,
}

impl FaultProxy {
    /// Start listening on `127.0.0.1:0` and forwarding to `upstream`.
    pub fn start(upstream: SocketAddr, cfg: FaultProxyConfig) -> Result<Self, RpcV2Error> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| RpcV2Error::Protocol(format!("bind fault proxy: {e}")))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| RpcV2Error::Protocol(format!("nonblocking fault proxy: {e}")))?;
        let addr = listener
            .local_addr()
            .map_err(|e| RpcV2Error::Protocol(format!("proxy local_addr: {e}")))?;
        let stop = Arc::new(AtomicBool::new(false));
        let partition_down = Arc::new(AtomicBool::new(false));
        let upstream = Arc::new(Mutex::new(upstream));
        let counters = Arc::new(SharedCounters::default());
        let req_faults = Arc::new(Mutex::new(VecDeque::from(cfg.request_faults)));
        let resp_faults = Arc::new(Mutex::new(VecDeque::from(cfg.response_faults)));
        let reorder_hold = Arc::new(Mutex::new(None));
        let on_response = cfg.on_response;
        let flap_every_n = cfg.flap_every_n;

        let stop_bg = Arc::clone(&stop);
        let part_bg = Arc::clone(&partition_down);
        let up_bg = Arc::clone(&upstream);
        let cnt_bg = Arc::clone(&counters);
        let rqf_bg = Arc::clone(&req_faults);
        let rsf_bg = Arc::clone(&resp_faults);
        let hold_bg = Arc::clone(&reorder_hold);

        let handle = thread::spawn(move || {
            let mut conns = Vec::new();
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((client, _)) => {
                        let n = cnt_bg.accepted.fetch_add(1, Ordering::Relaxed) + 1;
                        let flapped = flap_every_n > 0 && (n % u64::from(flap_every_n) == 0);
                        if part_bg.load(Ordering::SeqCst) || flapped {
                            cnt_bg.partition_drops.fetch_add(1, Ordering::Relaxed);
                            let _ = client.shutdown(Shutdown::Both);
                            continue;
                        }
                        let up_addr = match up_bg.lock() {
                            Ok(g) => *g,
                            Err(_) => break,
                        };
                        let cnt = Arc::clone(&cnt_bg);
                        let rqf = Arc::clone(&rqf_bg);
                        let rsf = Arc::clone(&rsf_bg);
                        let hold = Arc::clone(&hold_bg);
                        let part = Arc::clone(&part_bg);
                        let cb = on_response.clone();
                        conns.push(thread::spawn(move || {
                            proxy_conn(client, up_addr, cnt, rqf, rsf, hold, part, cb);
                        }));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for h in conns {
                let _ = h.join();
            }
        });

        Ok(Self {
            addr,
            stop,
            partition_down,
            upstream,
            counters,
            req_faults,
            resp_faults,
            reorder_hold,
            accept_thread: Some(handle),
        })
    }

    /// Listening address for clients to connect through this fault proxy.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Redirect subsequent connections to a restarted upstream address.
    pub fn set_upstream(&self, new_upstream: SocketAddr) {
        if let Ok(mut g) = self.upstream.lock() {
            *g = new_upstream;
        }
    }

    /// Toggle a hard link partition (`true` = drop/close connections, `false` = healed).
    pub fn set_partition(&self, down: bool) {
        self.partition_down.store(down, Ordering::SeqCst);
    }

    /// Queue an additional scripted request fault.
    pub fn push_request_fault(&self, fault: ProxyFault) {
        if let Ok(mut q) = self.req_faults.lock() {
            q.push_back(fault);
        }
    }

    /// Queue an additional scripted response fault.
    pub fn push_response_fault(&self, fault: ProxyFault) {
        if let Ok(mut q) = self.resp_faults.lock() {
            q.push_back(fault);
        }
    }

    /// Return current fault counters.
    pub fn stats(&self) -> FaultStats {
        FaultStats {
            forwarded: self.counters.forwarded.load(Ordering::Relaxed),
            delayed: self.counters.delayed.load(Ordering::Relaxed),
            dropped: self.counters.dropped.load(Ordering::Relaxed),
            duplicated: self.counters.duplicated.load(Ordering::Relaxed),
            reordered: self.counters.reordered.load(Ordering::Relaxed),
            corrupted: self.counters.corrupted.load(Ordering::Relaxed),
            resets: self.counters.resets.load(Ordering::Relaxed),
            partition_drops: self.counters.partition_drops.load(Ordering::Relaxed),
        }
    }

    /// Stop accepting new connections and wait for active proxy threads to exit.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.accept_thread.take() {
            let _ = h.join();
        }
        if let Ok(mut hold) = self.reorder_hold.lock() {
            *hold = None;
        }
    }
}

impl Drop for FaultProxy {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[allow(clippy::too_many_arguments)]
fn proxy_conn(
    mut client_r: TcpStream,
    up_addr: SocketAddr,
    cnt: Arc<SharedCounters>,
    req_faults: Arc<Mutex<VecDeque<ProxyFault>>>,
    resp_faults: Arc<Mutex<VecDeque<ProxyFault>>>,
    reorder_hold: Arc<Mutex<Option<HeldFrame>>>,
    part: Arc<AtomicBool>,
    on_response: Option<ResponseInterceptor>,
) {
    let Ok(mut up_r) = TcpStream::connect_timeout(&up_addr, Duration::from_millis(500)) else {
        cnt.resets.fetch_add(1, Ordering::Relaxed);
        let _ = client_r.shutdown(Shutdown::Both);
        return;
    };
    let _ = client_r.set_nodelay(true);
    let _ = up_r.set_nodelay(true);
    let _ = client_r.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = up_r.set_read_timeout(Some(Duration::from_secs(2)));
    let Ok(mut up_w) = up_r.try_clone() else {
        return;
    };
    let Ok(mut client_w) = client_r.try_clone() else {
        return;
    };

    let cnt_resp = Arc::clone(&cnt);
    let part_resp = Arc::clone(&part);
    let resp_thread = thread::spawn(move || {
        while let Ok(Some((kind, mut wire))) = read_raw_frame(&mut up_r) {
            if part_resp.load(Ordering::SeqCst) {
                cnt_resp.partition_drops.fetch_add(1, Ordering::Relaxed);
                let _ = client_w.shutdown(Shutdown::Both);
                break;
            }
            if let Some(cb) = &on_response {
                match cb(kind, &wire) {
                    InterceptAction::Forward => {}
                    InterceptAction::Drop => {
                        cnt_resp.dropped.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    InterceptAction::DropAndReset => {
                        cnt_resp.dropped.fetch_add(1, Ordering::Relaxed);
                        cnt_resp.resets.fetch_add(1, Ordering::Relaxed);
                        let _ = client_w.shutdown(Shutdown::Both);
                        break;
                    }
                }
            }
            let fault = if kind == FrameKind::UnaryResponse {
                resp_faults.lock().ok().and_then(|mut q| q.pop_front())
            } else {
                None
            };
            if !apply_fault(fault, &mut wire, &mut client_w, &cnt_resp, None) {
                break;
            }
        }
    });

    let mut keep_up_write_open = false;
    while let Ok(Some((kind, mut wire))) = read_raw_frame(&mut client_r) {
        if part.load(Ordering::SeqCst) {
            cnt.partition_drops.fetch_add(1, Ordering::Relaxed);
            let _ = up_w.shutdown(Shutdown::Both);
            let _ = client_r.shutdown(Shutdown::Both);
            break;
        }
        let fault = if matches!(kind, FrameKind::UnaryRequest | FrameKind::StreamOpen) {
            req_faults.lock().ok().and_then(|mut q| q.pop_front())
        } else {
            None
        };
        if matches!(fault, Some(ProxyFault::ReorderNextPair)) {
            keep_up_write_open = true;
        }
        if !apply_fault(fault, &mut wire, &mut up_w, &cnt, Some(&reorder_hold)) {
            let _ = up_w.shutdown(Shutdown::Both);
            break;
        }
    }
    if !keep_up_write_open {
        let _ = up_w.shutdown(Shutdown::Write);
    }
    let _ = resp_thread.join();
}

fn apply_fault(
    fault: Option<ProxyFault>,
    wire: &mut [u8],
    dst: &mut TcpStream,
    cnt: &SharedCounters,
    reorder_hold: Option<&Arc<Mutex<Option<HeldFrame>>>>,
) -> bool {
    match fault {
        None => {
            let ok = dst.write_all(wire).and_then(|()| dst.flush()).is_ok();
            if ok {
                cnt.forwarded.fetch_add(1, Ordering::Relaxed);
            }
            // Release any earlier held request onto its own upstream socket after forwarding this one.
            if let Some(hold_arc) = reorder_hold {
                let held = hold_arc.lock().ok().and_then(|mut g| g.take());
                if let Some((prev, mut prev_dst)) = held {
                    if prev_dst.write_all(&prev).and_then(|()| prev_dst.flush()).is_ok() {
                        cnt.reordered.fetch_add(1, Ordering::Relaxed);
                        cnt.forwarded.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = prev_dst.shutdown(Shutdown::Write);
                }
            }
            ok
        }
        Some(ProxyFault::Delay(ms)) => {
            cnt.delayed.fetch_add(1, Ordering::Relaxed);
            thread::sleep(Duration::from_millis(ms));
            let ok = dst.write_all(wire).and_then(|()| dst.flush()).is_ok();
            if ok {
                cnt.forwarded.fetch_add(1, Ordering::Relaxed);
            }
            ok
        }
        Some(ProxyFault::Drop) => {
            cnt.dropped.fetch_add(1, Ordering::Relaxed);
            true
        }
        Some(ProxyFault::Duplicate) => {
            cnt.duplicated.fetch_add(1, Ordering::Relaxed);
            let ok1 = dst.write_all(wire).and_then(|()| dst.flush()).is_ok();
            let ok2 = dst.write_all(wire).and_then(|()| dst.flush()).is_ok();
            if ok1 {
                cnt.forwarded.fetch_add(1, Ordering::Relaxed);
            }
            if ok2 {
                cnt.forwarded.fetch_add(1, Ordering::Relaxed);
            }
            ok1 && ok2
        }
        Some(ProxyFault::ReorderNextPair) => {
            if let (Some(hold_arc), Ok(cloned)) = (reorder_hold, dst.try_clone()) {
                if let Ok(mut g) = hold_arc.lock() {
                    if let Some((prev, mut prev_dst)) = g.replace((wire.to_vec(), cloned)) {
                        let _ = prev_dst.write_all(&prev).and_then(|()| prev_dst.flush());
                        let _ = prev_dst.shutdown(Shutdown::Write);
                        cnt.reordered.fetch_add(1, Ordering::Relaxed);
                        cnt.forwarded.fetch_add(1, Ordering::Relaxed);
                    }
                    return true;
                }
            }
            dst.write_all(wire).and_then(|()| dst.flush()).is_ok()
        }
        Some(ProxyFault::Corrupt) => {
            cnt.corrupted.fetch_add(1, Ordering::Relaxed);
            if let Some(last) = wire.last_mut() {
                *last ^= 0x01;
            }
            let ok = dst.write_all(wire).and_then(|()| dst.flush()).is_ok();
            if ok {
                cnt.forwarded.fetch_add(1, Ordering::Relaxed);
            }
            ok
        }
        Some(ProxyFault::Reset) => {
            cnt.resets.fetch_add(1, Ordering::Relaxed);
            let _ = dst.shutdown(Shutdown::Both);
            false
        }
    }
}
