//! Live TCP loopback server combining `slime-net` (HTTP/1.1, HTTP/2, WS, RPC),
//! `slime-store` (CRC32C WAL + CoW snapshots), and compiled Slime domain rules.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use slime_net::http1::{Http1Config, Http1Error, Http1Request, Http1Response, Reply};
use slime_net::http2::{H2Connection, H2Event, H2Frame, CLIENT_PREFACE};
use slime_net::rpc::{IfaceDigest, RpcError, RpcServer};
use slime_net::ws::{ws_accept_key, WsCloseCode, WsConfig, WsError, WsFrame, WsMessage, WsOpcode, WsReassembler};
use slime_store::{OsStoreFs, StoreError};

use crate::engine::{HookFn, OrderEngine};
use crate::protocol::{is_json_content_type, parse_import_body, parse_lookup_target, LookupTarget, Problem};
use crate::slime_ffi;

/// Canonical interface contract hashed into `IfaceDigest` for capability RPC compatibility.
pub const ORDER_SERVICE_IFACE_JSON: &str =
    r#"{"service":"OrderService","version":"0.5.0","methods":["health","import","get_order","get_request"]}"#;

#[derive(Clone, Copy, Debug)]
pub struct ServiceConfig {
    pub capacity: usize,
    pub max_connections: usize,
    pub max_header_bytes: usize,
    pub max_body_bytes: usize,
    pub max_requests_per_conn: usize,
    pub deadline: Duration,
    pub checkpoint_every: u64,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            capacity: 64,
            max_connections: 128,
            max_header_bytes: 4096,
            max_body_bytes: 16 * 1024,
            max_requests_per_conn: 256,
            deadline: Duration::from_secs(2),
            checkpoint_every: 0,
        }
    }
}

struct SharedState {
    cfg: ServiceConfig,
    http_cfg: Http1Config,
    engine: Mutex<OrderEngine<OsStoreFs>>,
    rpc: RpcServer,
    in_flight: AtomicUsize,
    active_conns: AtomicUsize,
    shutdown: AtomicBool,
}

struct SlotGuard<'a> {
    counter: &'a AtomicUsize,
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

struct ConnGuard<'a> {
    counter: &'a AtomicUsize,
}

impl Drop for ConnGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct OrderServer {
    addr: SocketAddr,
    state: Arc<SharedState>,
    accept_thread: Option<JoinHandle<()>>,
}

impl OrderServer {
    pub fn start(data_dir: &Path, port: u16, cfg: ServiceConfig) -> Result<Self, String> {
        let fs = OsStoreFs::open(data_dir).map_err(|e| e.to_string())?;
        let engine = OrderEngine::open(fs)
            .map_err(|e| e.to_string())?
            .with_checkpoint_every(cfg.checkpoint_every);
        Self::start_with_engine(engine, port, cfg)
    }

    pub fn start_with_engine(
        engine: OrderEngine<OsStoreFs>,
        port: u16,
        cfg: ServiceConfig,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;

        let http_cfg = Http1Config {
            max_headers: 64,
            max_header_bytes: cfg.max_header_bytes,
            max_body_bytes: cfg.max_body_bytes,
            deadline: cfg.deadline,
            max_pool_idle: cfg.max_connections,
        };

        let holder: Arc<Mutex<Option<Arc<SharedState>>>> = Arc::new(Mutex::new(None));
        let rpc = build_rpc_server(Arc::clone(&holder));
        let final_state = Arc::new(SharedState {
            cfg,
            http_cfg,
            engine: Mutex::new(engine),
            rpc,
            in_flight: AtomicUsize::new(0),
            active_conns: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
        });
        if let Ok(mut slot) = holder.lock() {
            *slot = Some(Arc::clone(&final_state));
        }

        let accept_state = Arc::clone(&final_state);
        let accept_thread = thread::spawn(move || accept_loop(listener, accept_state));

        Ok(Self {
            addr,
            state: final_state,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn set_hooks(&self, before_commit: Option<HookFn>, after_commit: Option<HookFn>) {
        if let Ok(mut eng) = self.state.engine.lock() {
            eng.set_hooks(before_commit, after_commit);
        }
    }

    pub fn checkpoint(&self) -> Result<u64, StoreError> {
        let mut eng = self
            .state
            .engine
            .lock()
            .map_err(|_| StoreError::InvalidState("engine mutex poisoned".into()))?;
        eng.checkpoint()
    }

    pub fn stats(&self) -> Result<slime_store::StoreStats, StoreError> {
        let eng = self
            .state
            .engine
            .lock()
            .map_err(|_| StoreError::InvalidState("engine mutex poisoned".into()))?;
        Ok(eng.stats())
    }

    /// Stops accepting new connections and waits for all in-flight admitted work to drain.
    pub fn stop(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if self.state.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        // Wake the blocking `accept()` loop cleanly.
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for OrderServer {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

pub fn iface_digest() -> IfaceDigest {
    IfaceDigest::from_iface_json(ORDER_SERVICE_IFACE_JSON.as_bytes())
}

fn build_rpc_server(holder: Arc<Mutex<Option<Arc<SharedState>>>>) -> RpcServer {
    let mut rpc = RpcServer::new(iface_digest());

    rpc.register(
        "OrderService.health",
        Arc::new(|_env| Ok(b"{\"ok\":true}".to_vec())),
    );

    let h_import = Arc::clone(&holder);
    rpc.register(
        "OrderService.import",
        Arc::new(move |env| {
            let state = get_state(&h_import)?;
            let deadline = Instant::now() + state.cfg.deadline;
            let req = parse_import_body(&env.payload).map_err(problem_to_rpc)?;
            run_with_slot(&state, |eng| eng.import(&req, deadline)).map_err(problem_to_rpc)
        }),
    );

    let h_order = Arc::clone(&holder);
    rpc.register(
        "OrderService.get_order",
        Arc::new(move |env| {
            let state = get_state(&h_order)?;
            let deadline = Instant::now() + state.cfg.deadline;
            let id_str =
                std::str::from_utf8(&env.payload).map_err(|_| RpcError::BadFrame("non-UTF8 id"))?;
            let path = format!("/orders/{id_str}");
            let LookupTarget::Order(key) = parse_lookup_target(&path).map_err(problem_to_rpc)? else {
                return Err(RpcError::BadFrame("expected order id"));
            };
            run_with_slot(&state, |eng| eng.get_order(&key, deadline)).map_err(problem_to_rpc)
        }),
    );

    let h_req = Arc::clone(&holder);
    rpc.register(
        "OrderService.get_request",
        Arc::new(move |env| {
            let state = get_state(&h_req)?;
            let deadline = Instant::now() + state.cfg.deadline;
            let id_str =
                std::str::from_utf8(&env.payload).map_err(|_| RpcError::BadFrame("non-UTF8 id"))?;
            let path = format!("/requests/{id_str}");
            let LookupTarget::Request(key) =
                parse_lookup_target(&path).map_err(problem_to_rpc)?
            else {
                return Err(RpcError::BadFrame("expected request id"));
            };
            run_with_slot(&state, |eng| eng.get_request(&key, deadline)).map_err(problem_to_rpc)
        }),
    );

    rpc
}

fn get_state(holder: &Mutex<Option<Arc<SharedState>>>) -> Result<Arc<SharedState>, RpcError> {
    holder
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .ok_or(RpcError::Overloaded)
}

fn problem_to_rpc(p: Problem) -> RpcError {
    match p.status {
        429 | 503 => RpcError::Overloaded,
        _ => RpcError::Remote {
            code: format!("HTTP_{}", p.status),
            message: p.error.to_owned(),
        },
    }
}

fn accept_loop(listener: TcpListener, state: Arc<SharedState>) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    for incoming in listener.incoming() {
        let Ok(stream) = incoming else {
            if state.shutdown.load(Ordering::Acquire) {
                break;
            }
            continue;
        };
        if state.shutdown.load(Ordering::Acquire) {
            break;
        }
        if !try_acquire(&state.active_conns, state.cfg.max_connections) {
            drop(stream);
            continue;
        }
        let conn_state = Arc::clone(&state);
        workers.push(thread::spawn(move || {
            let _guard = ConnGuard {
                counter: &conn_state.active_conns,
            };
            handle_connection(stream, &conn_state);
        }));
        workers.retain(|h| !h.is_finished());
    }
    for worker in workers {
        let _ = worker.join();
    }
}

fn try_acquire(counter: &AtomicUsize, limit: usize) -> bool {
    let mut current = counter.load(Ordering::Acquire);
    while current < limit {
        match counter.compare_exchange_weak(
            current,
            current + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(observed) => current = observed,
        }
    }
    false
}

fn run_with_slot<T>(
    state: &SharedState,
    f: impl FnOnce(&mut OrderEngine<OsStoreFs>) -> Result<T, Problem>,
) -> Result<T, Problem> {
    if !try_acquire(&state.in_flight, state.cfg.capacity) {
        return Err(Problem::new(429, "queue_full"));
    }
    let _slot = SlotGuard {
        counter: &state.in_flight,
    };
    let mut eng = state
        .engine
        .lock()
        .map_err(|_| Problem::new(503, "storage_unavailable"))?;
    f(&mut eng)
}

fn json_response(status: u16, reason: &str, body: Vec<u8>, keep_alive: bool) -> Http1Response {
    let mut resp = Http1Response::new(status, reason, body);
    resp.headers
        .push(("Content-Type".to_owned(), "application/json".to_owned()));
    resp.keep_alive = keep_alive;
    resp
}

fn problem_response(problem: &Problem) -> Http1Response {
    json_response(problem.status, problem.reason, problem.json_body(), false)
}

fn send_http1_reply(stream: &mut TcpStream, resp: &Http1Response) -> io::Result<()> {
    let wire = Reply::new(None).respond(resp);
    stream.write_all(&wire)
}

fn handle_connection(mut stream: TcpStream, state: &SharedState) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(state.cfg.deadline));

    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let mut req_started: Option<Instant> = None;
    let mut served = 0usize;

    loop {
        if state.shutdown.load(Ordering::Acquire) {
            return;
        }
        // Detect HTTP/2 prior-knowledge preface (`PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n`).
        if served == 0 && buf.len() >= 4 && &buf[..4] == b"PRI " {
            if buf.len() >= CLIENT_PREFACE.len() {
                handle_h2(stream, buf, state);
                return;
            }
            match stream.read(&mut tmp) {
                Ok(0) => return,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    continue;
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    let _ = send_http1_reply(&mut stream, &problem_response(&Problem::new(504, "deadline")));
                    return;
                }
                Err(_) => return,
            }
        }

        if !buf.is_empty() {
            match Http1Request::parse(&buf, &state.http_cfg, req_started) {
                Ok(req) => {
                    let deadline = req_started.unwrap_or_else(Instant::now) + state.cfg.deadline;
                    let consumed = req.consumed;
                    let can_keep_alive = req.keep_alive
                        && served + 1 < state.cfg.max_requests_per_conn
                        && !state.shutdown.load(Ordering::Acquire);

                    if req.method == "GET"
                        && req.target == "/ws"
                        && req
                            .header("upgrade")
                            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
                    {
                        if let Some(ws_key) = req.header("sec-websocket-key") {
                            let ws_key = ws_key.to_owned();
                            buf.drain(..consumed);
                            handle_websocket(stream, buf, &ws_key, state);
                            return;
                        }
                        let _ = send_http1_reply(
                            &mut stream,
                            &problem_response(&Problem::new(400, "missing_ws_key")),
                        );
                        return;
                    }

                    let resp = handle_parsed_request(&req, state, deadline, can_keep_alive);
                    let close_after = !resp.keep_alive;
                    buf.drain(..consumed);
                    served += 1;
                    req_started = (!buf.is_empty()).then(Instant::now);

                    if send_http1_reply(&mut stream, &resp).is_err() || close_after {
                        return;
                    }
                    continue;
                }
                Err(Http1Error::Incomplete) => {
                    if req_started.is_some_and(|t| t.elapsed() >= state.cfg.deadline) {
                        let _ = send_http1_reply(
                            &mut stream,
                            &problem_response(&Problem::new(504, "deadline")),
                        );
                        return;
                    }
                }
                Err(Http1Error::BodyLimit) => {
                    let _ = send_http1_reply(
                        &mut stream,
                        &problem_response(&Problem::new(413, "body_too_large")),
                    );
                    return;
                }
                Err(Http1Error::HeaderLimit) => {
                    let _ = send_http1_reply(
                        &mut stream,
                        &problem_response(&Problem::new(431, "headers_too_large")),
                    );
                    return;
                }
                Err(Http1Error::DeadlineExceeded) => {
                    let _ = send_http1_reply(
                        &mut stream,
                        &problem_response(&Problem::new(504, "deadline")),
                    );
                    return;
                }
                Err(Http1Error::Malformed(_)) => {
                    let _ = send_http1_reply(
                        &mut stream,
                        &problem_response(&Problem::new(400, "malformed_request")),
                    );
                    return;
                }
            }
        }

        match stream.read(&mut tmp) {
            Ok(0) => return,
            Ok(n) => {
                if req_started.is_none() {
                    req_started = Some(Instant::now());
                }
                buf.extend_from_slice(&tmp[..n]);
                if buf.len() > state.cfg.max_header_bytes + state.cfg.max_body_bytes + 4096 {
                    let _ = send_http1_reply(
                        &mut stream,
                        &problem_response(&Problem::new(413, "body_too_large")),
                    );
                    return;
                }
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                if !buf.is_empty() {
                    let _ = send_http1_reply(
                        &mut stream,
                        &problem_response(&Problem::new(504, "deadline")),
                    );
                }
                return;
            }
            Err(_) => return,
        }
    }
}

fn handle_parsed_request(
    req: &Http1Request<'_>,
    state: &SharedState,
    deadline: Instant,
    keep_alive: bool,
) -> Http1Response {
    if req.method == "GET" && req.target == "/health" {
        return json_response(200, "OK", b"{\"ok\":true}".to_vec(), keep_alive);
    }
    if req.method == "POST" && req.target.starts_with("/__slime_rpc/") {
        let wire = state.rpc.dispatch_binary(&req.body);
        let mut resp = Http1Response::new(200, "OK", wire);
        resp.headers.push((
            "Content-Type".to_owned(),
            "application/x-slime-rpc".to_owned(),
        ));
        resp.keep_alive = keep_alive;
        return resp;
    }

    let result = dispatch_domain(
        req.method,
        req.target,
        req.header("content-type"),
        &req.body,
        state,
        deadline,
    );
    match result {
        Ok(body) => json_response(200, "OK", body, keep_alive),
        Err(problem) => problem_response(&problem),
    }
}

fn dispatch_domain(
    method: &str,
    target: &str,
    content_type: Option<&str>,
    body: &[u8],
    state: &SharedState,
    deadline: Instant,
) -> Result<Vec<u8>, Problem> {
    if method == "GET" && target == "/health" {
        return Ok(b"{\"ok\":true}".to_vec());
    }
    if method == "GET" {
        let lookup = parse_lookup_target(target)?;
        if Instant::now() >= deadline {
            return Err(Problem::new(504, "deadline"));
        }
        return run_with_slot(state, |eng| match lookup {
            LookupTarget::Order(id) => eng.get_order(&id, deadline),
            LookupTarget::Request(id) => eng.get_request(&id, deadline),
        });
    }
    if method == "POST" && target == "/import" {
        if !is_json_content_type(content_type) {
            return Err(Problem::new(415, "expected_json"));
        }
        if body.len() > state.cfg.max_body_bytes {
            return Err(Problem::new(413, "body_too_large"));
        }
        let parsed = parse_import_body(body)?;
        if Instant::now() >= deadline {
            return Err(Problem::new(504, "deadline"));
        }
        return run_with_slot(state, |eng| eng.import(&parsed, deadline));
    }
    Err(Problem::new(404, "not_found"))
}

type PendingH2Stream = (Vec<(String, String)>, Vec<u8>);

fn handle_h2(mut stream: TcpStream, mut buf: Vec<u8>, state: &SharedState) {
    let mut conn = H2Connection::new(true);
    let rest = match conn.consume_preface(&buf) {
        Ok(slice) => slice.to_vec(),
        Err(_) => return,
    };
    buf = rest;
    if stream.write_all(&conn.drain_outbound()).is_err() {
        return;
    }

    let mut pending: HashMap<u32, PendingH2Stream> = HashMap::new();
    let max_h2_buf = conn.max_frame_size.saturating_add(9).saturating_add(4096);
    let mut tmp = [0u8; 4096];

    loop {
        while buf.len() >= 9 {
            let hdr_len = ((buf[0] as usize) << 16) | ((buf[1] as usize) << 8) | (buf[2] as usize);
            if hdr_len > conn.max_frame_size {
                return;
            }
            if buf.len() < 9 + hdr_len {
                break;
            }
            let Ok((frame, used)) = H2Frame::decode(&buf, conn.max_frame_size) else {
                return;
            };
            buf.drain(..used);
            let event = match conn.receive_frame(frame) {
                Ok(ev) => ev,
                Err(_) => return,
            };
            if let Some(ev) = event {
                match ev {
                    H2Event::Headers {
                        stream_id,
                        headers,
                        end_stream,
                    } => {
                        if end_stream {
                            respond_h2_stream(&mut conn, stream_id, &headers, &[], state);
                        } else {
                            pending.insert(stream_id, (headers, Vec::new()));
                        }
                    }
                    H2Event::Data {
                        stream_id,
                        bytes,
                        end_stream,
                    } => {
                        if let Some(entry) = pending.get_mut(&stream_id) {
                            if entry.1.len().saturating_add(bytes.len()) > state.cfg.max_body_bytes
                            {
                                pending.remove(&stream_id);
                                send_h2_json(
                                    &mut conn,
                                    stream_id,
                                    413,
                                    &Problem::new(413, "body_too_large").json_body(),
                                );
                            } else {
                                entry.1.extend_from_slice(&bytes);
                                if end_stream {
                                    if let Some((headers, body)) = pending.remove(&stream_id) {
                                        respond_h2_stream(&mut conn, stream_id, &headers, &body, state);
                                    }
                                }
                            }
                        }
                    }
                    H2Event::Reset { stream_id, .. } => {
                        pending.remove(&stream_id);
                    }
                    H2Event::GoAway { .. } => {
                        let _ = stream.write_all(&conn.drain_outbound());
                        return;
                    }
                    H2Event::SettingsUpdated => {}
                }
            }
            let out = conn.drain_outbound();
            if !out.is_empty() && stream.write_all(&out).is_err() {
                return;
            }
        }

        if state.shutdown.load(Ordering::Acquire) {
            return;
        }
        match stream.read(&mut tmp) {
            Ok(0) => return,
            Ok(n) => {
                if buf.len().saturating_add(n) > max_h2_buf {
                    return;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            Err(_) => return,
        }
    }
}

fn respond_h2_stream(
    conn: &mut H2Connection,
    stream_id: u32,
    headers: &[(String, String)],
    body: &[u8],
    state: &SharedState,
) {
    let find = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    };
    let method = find(":method").unwrap_or("");
    let target = find(":path").unwrap_or("");
    let content_type = find("content-type");

    if method == "POST" && target.starts_with("/__slime_rpc/") {
        let _ = state.rpc.dispatch_h2(conn, stream_id, body);
        return;
    }

    let deadline = Instant::now() + state.cfg.deadline;
    match dispatch_domain(method, target, content_type, body, state, deadline) {
        Ok(resp_body) => send_h2_json(conn, stream_id, 200, &resp_body),
        Err(problem) => send_h2_json(conn, stream_id, problem.status, &problem.json_body()),
    }
}

fn send_h2_json(conn: &mut H2Connection, stream_id: u32, status: u16, body: &[u8]) {
    let status_s = status.to_string();
    let len_s = body.len().to_string();
    let _ = conn.send_headers(
        stream_id,
        &[
            (":status", &status_s),
            ("content-type", "application/json"),
            ("content-length", &len_s),
        ],
        false,
        true,
    );
    let _ = conn.send_data(stream_id, body.to_vec(), true);
}

fn handle_websocket(mut stream: TcpStream, mut buf: Vec<u8>, client_key: &str, state: &SharedState) {
    let accept = ws_accept_key(client_key);
    let handshake = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    if stream.write_all(handshake.as_bytes()).is_err() {
        return;
    }

    let ws_cfg = WsConfig::server(state.cfg.max_body_bytes);
    let mut reassembler = WsReassembler::new(state.cfg.max_body_bytes);
    let mut tmp = [0u8; 4096];

    loop {
        while !buf.is_empty() {
            match WsFrame::decode(&buf, &ws_cfg) {
                Ok((frame, used)) => {
                    buf.drain(..used);
                    match reassembler.push_frame(frame) {
                        Ok(Some(WsMessage::Ping(payload))) => {
                            let pong = WsFrame {
                                fin: true,
                                opcode: WsOpcode::Pong,
                                payload,
                            };
                            if stream.write_all(&pong.encode(None)).is_err() {
                                return;
                            }
                        }
                        Ok(Some(WsMessage::Close(code, _))) => {
                            let payload = code
                                .unwrap_or(WsCloseCode::NORMAL)
                                .0
                                .to_be_bytes()
                                .to_vec();
                            let close = WsFrame {
                                fin: true,
                                opcode: WsOpcode::Close,
                                payload,
                            };
                            let _ = stream.write_all(&close.encode(None));
                            return;
                        }
                        Ok(Some(WsMessage::Text(text))) => {
                            let reply_bytes = handle_ws_text(&text, state);
                            let out = WsFrame {
                                fin: true,
                                opcode: WsOpcode::Text,
                                payload: reply_bytes,
                            };
                            if stream.write_all(&out.encode(None)).is_err() {
                                return;
                            }
                        }
                        Ok(Some(WsMessage::Binary(_))) | Ok(Some(WsMessage::Pong(_))) | Ok(None) => {}
                        Err(_) => return,
                    }
                }
                Err(WsError::Incomplete) => break,
                Err(_) => return,
            }
        }
        match stream.read(&mut tmp) {
            Ok(0) => return,
            Ok(n) => {
                let max_ws_buf = state.cfg.max_body_bytes.saturating_add(14).max(65_536);
                if buf.len().saturating_add(n) > max_ws_buf {
                    return;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            Err(_) => return,
        }
    }
}

fn handle_ws_text(text: &str, state: &SharedState) -> Vec<u8> {
    let trimmed = text.trim();
    if trimmed == "health" {
        return b"{\"ok\":true}".to_vec();
    }
    let deadline = Instant::now() + state.cfg.deadline;
    if let Some(path) = trimmed.strip_prefix("GET ") {
        return match dispatch_domain("GET", path.trim(), None, &[], state, deadline) {
            Ok(body) => body,
            Err(problem) => problem.json_body(),
        };
    }
    match dispatch_domain(
        "POST",
        "/import",
        Some("application/json"),
        trimmed.as_bytes(),
        state,
        deadline,
    ) {
        Ok(body) => body,
        Err(problem) => problem.json_body(),
    }
}

/// Checks deadline helper exposed for unit sanity (delegates to Slime FFI).
pub fn is_within_deadline(now_ms: u64, deadline_ms: u64) -> bool {
    slime_ffi::within_deadline(now_ms, deadline_ms)
}
