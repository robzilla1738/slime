//! Independent blind adversarial review tests for S08 (`slime-net::rpc` `SRP2` engine).
//!
//! Covers:
//! - Non-idempotent and keyless-write retry refusal across req reset, resp drop/reset, corrupt,
//!   and `BeforeSend` connection refusal
//! - Schema major mismatch, minor forward compatibility, required/optional features, 3-hop unknown
//!   TLV preservation, duplicate TLV tags, mismatched `server_version`, and spoofed `request_id=0`
//! - Real OS `SIGKILL` before and after WAL commit around retention window expiry, torn WAL tail,
//!   mid-WAL corruption, concurrent conflicting duplicates, and `compacted_cutoff_ms` bypass
//! - Heavy duplicate + reorder + corrupt + drop + reset + flap + partition storm across 3 real PIDs
//! - 2-hop unary & streaming cancel/deadline propagation, silent-server `io_timeout`, and
//!   pre-cancelled empty streams
//! - Concurrent ownership-transfer double-spend race, restart persistence, failed-handler epoch
//!   burn, and `epoch = u64::MAX` saturation
//! - Cross-machine `SLMDRP01` missing-span, missing-leaf-node, missing-decision, empty-transfer,
//!   conflicting-parent, conflicting-WAL-commit, and cycle/tamper checks
//! - Genuine 1-line `ProviderEndpoint::Local` -> `ProviderEndpoint::Remote` parity proof

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use slime_net::rpc::protocol::{encode_frame, read_frame, write_frame};
use slime_net::rpc::{
    now_unix_ms, verify_and_replay_offline, CallContext, CancellationToken, ClientConfig, Deadline,
    DedupLookup, FaultProxy, FaultProxyConfig, FrameKind, HandlerDecisionMeta, HandlerOutput,
    IdempotencyClass, IdempotencyStore, InterceptAction, LinkStage, NodeTraceLog, OwnershipLedger,
    OwnershipTransfer, ProviderEndpoint, ProxyFault, ReplayVerdict, RetryPolicy, RpcV2Client,
    RpcV2Error, RpcV2Request, RpcV2Response, RpcV2Server, SchemaVersion, TcpRpcServer,
    TraceCollector, TraceContext, TraceEvent, TraceEventKind, UnifiedRecording, VersionedMessage,
    FEATURE_OPT_OWNERSHIP, FEATURE_OPT_TRACE,
};
use slime_net::sha256;

const TAG_REQ_ID: u16 = 1;
const TAG_CSV: u16 = 2;
const TAG_DECISIONS: u16 = 3;
const TAG_TOTAL: u16 = 4;
const TAG_COUNT: u16 = 5;
const TAG_ITEM: u16 = 6;
const TAG_STREAM_N: u16 = 7;
const TAG_DELAY_MS: u16 = 8;
const TAG_UNKNOWN_BIN: u16 = 7777;
const TAG_UNKNOWN_EMPTY: u16 = 7778;

fn temp_dir(label: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "slime_s08_adv_{label}_{}_{}",
        std::process::id(),
        now_unix_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp");
    dir
}

type BatchResult = (Vec<u8>, i64, BTreeMap<u64, i64>);

fn eval_orders(existing: &BTreeMap<u64, i64>, rows: &[(u64, i64)]) -> Result<BatchResult, &'static str> {
    let mut staged = existing.clone();
    let mut decs = Vec::with_capacity(rows.len());
    let mut delta = 0i64;
    for &(id, cents) in rows {
        if cents < 0 {
            decs.push(3u8);
            continue;
        }
        match staged.get(&id).copied() {
            None => {
                delta = delta.checked_add(cents).ok_or("422")?;
                staged.insert(id, cents);
                decs.push(1u8);
            }
            Some(old) if old == cents => decs.push(2u8),
            Some(_) => decs.push(4u8),
        }
    }
    let total = existing
        .values()
        .try_fold(0i64, |acc, &v| acc.checked_add(v))
        .and_then(|b| b.checked_add(delta))
        .ok_or("422")?;
    Ok((decs, total, staged))
}

fn parse_csv(csv: &str) -> Result<Vec<(u64, i64)>, &'static str> {
    let mut rows = Vec::new();
    for line in csv.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let (a, b) = t.split_once(',').ok_or("400")?;
        rows.push((a.parse().map_err(|_| "400")?, b.parse().map_err(|_| "400")?));
    }
    if rows.is_empty() {
        return Err("400");
    }
    Ok(rows)
}

fn enc_input(existing: &BTreeMap<u64, i64>, rows: &[(u64, i64)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(existing.len() as u32).to_be_bytes());
    for (&k, &v) in existing {
        out.extend_from_slice(&k.to_be_bytes());
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend_from_slice(&(rows.len() as u32).to_be_bytes());
    for &(k, v) in rows {
        out.extend_from_slice(&k.to_be_bytes());
        out.extend_from_slice(&v.to_be_bytes());
    }
    out
}

fn oracle(ev: &TraceEvent) -> Option<[u8; 32]> {
    if ev.method != "worker.apply" {
        return None;
    }
    let b = &ev.replay_input;
    let mut p = 0usize;
    let ex_n = u32::from_be_bytes(b.get(p..p + 4)?.try_into().ok()?) as usize;
    p += 4;
    let mut ex = BTreeMap::new();
    for _ in 0..ex_n {
        let k = u64::from_be_bytes(b.get(p..p + 8)?.try_into().ok()?);
        let v = i64::from_be_bytes(b.get(p + 8..p + 16)?.try_into().ok()?);
        ex.insert(k, v);
        p += 16;
    }
    let rn = u32::from_be_bytes(b.get(p..p + 4)?.try_into().ok()?) as usize;
    p += 4;
    let mut rows = Vec::with_capacity(rn);
    for _ in 0..rn {
        let k = u64::from_be_bytes(b.get(p..p + 8)?.try_into().ok()?);
        let v = i64::from_be_bytes(b.get(p + 8..p + 16)?.try_into().ok()?);
        rows.push((k, v));
        p += 16;
    }
    let (decs, total, _) = eval_orders(&ex, &rows).ok()?;
    let dstr = decs.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
    Some(sha256(format!("{dstr}|{total}").as_bytes()))
}

struct WorkerState {
    orders: BTreeMap<u64, i64>,
    applies: u64,
    wal: PathBuf,
}

impl WorkerState {
    fn open(dir: &Path) -> Self {
        let wal = dir.join("orders.wal");
        let mut orders = BTreeMap::new();
        if let Ok(s) = fs::read_to_string(&wal) {
            for line in s.lines() {
                if let Some((a, b)) = line.split_once(',') {
                    if let (Ok(k), Ok(v)) = (a.parse::<u64>(), b.parse::<i64>()) {
                        orders.insert(k, v);
                    }
                }
            }
        }
        Self { orders, applies: 0, wal }
    }

    fn append(&self, inserted: &[(u64, i64)]) -> Result<(), RpcV2Error> {
        if inserted.is_empty() {
            return Ok(());
        }
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.wal)
            .map_err(|e| RpcV2Error::Protocol(e.to_string()))?;
        for &(id, cents) in inserted {
            writeln!(f, "{id},{cents}").map_err(|e| RpcV2Error::Protocol(e.to_string()))?;
        }
        f.sync_all().map_err(|e| RpcV2Error::Protocol(e.to_string()))
    }
}

#[allow(clippy::too_many_arguments)]
fn make_worker(
    dir: &Path,
    ver: SchemaVersion,
    retention_ms: u64,
    req_features: u32,
    trace: TraceCollector,
    crash_marker: Option<PathBuf>,
    ledger_init: Option<OwnershipLedger>,
    seen_cancel: Option<Arc<AtomicBool>>,
    seen_deadline: Option<Arc<AtomicU64>>,
    hits_counter: Option<Arc<AtomicU64>>,
) -> Arc<RpcV2Server> {
    let dedup = IdempotencyStore::open(dir.join("dedup"), retention_ms, 64).expect("dedup");
    let ledger_path = dir.join("ownership.snap");
    let ledger = if ledger_path.exists() {
        OwnershipLedger::decode(&fs::read(&ledger_path).expect("read snap")).expect("decode snap")
    } else {
        ledger_init.unwrap_or_default()
    };
    let st = Arc::new(Mutex::new(WorkerState::open(dir)));
    let mut srv = RpcV2Server::new(ver)
        .with_required_features(req_features)
        .with_idempotency_store(dedup)
        .with_ownership_ledger(Arc::new(Mutex::new(ledger)), Some(ledger_path))
        .with_trace_collector(trace);

    let st_a = Arc::clone(&st);
    let hits_a = hits_counter.clone();
    srv.register_unary(
        "worker.apply",
        Arc::new(move |ctx: &CallContext<'_>, msg: &VersionedMessage| {
            if let Some(h) = &hits_a {
                h.fetch_add(1, Ordering::SeqCst);
            }
            let csv = msg.get_string(TAG_CSV)?.ok_or(RpcV2Error::Remote {
                code: "400".into(),
                message: "missing csv".into(),
            })?;
            let rows = parse_csv(&csv).map_err(|c| RpcV2Error::Remote {
                code: c.into(),
                message: "bad csv".into(),
            })?;
            if let Some(m) = &crash_marker {
                let _ = fs::write(m, b"ready");
                thread::sleep(Duration::from_secs(10));
            }
            if let Some(delay) = msg.get_u64(TAG_DELAY_MS)? {
                let mut waited = 0u64;
                while waited < delay {
                    if ctx.cancel.is_cancelled() {
                        return Err(RpcV2Error::Cancelled);
                    }
                    thread::sleep(Duration::from_millis(10));
                    waited += 10;
                }
            }
            let mut g = st_a.lock().map_err(|_| RpcV2Error::Protocol("poisoned".into()))?;
            let (decs, total, staged) = eval_orders(&g.orders, &rows).map_err(|c| RpcV2Error::Remote {
                code: c.into(),
                message: "overflow".into(),
            })?;
            let ins: Vec<(u64, i64)> = rows
                .iter()
                .zip(decs.iter())
                .filter_map(|(&r, &d)| if d == 1 { Some(r) } else { None })
                .collect();
            g.append(&ins)?;
            let replay_in = enc_input(&g.orders, &rows);
            g.orders = staged;
            g.applies += 1;
            let dstr = decs.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
            let mut resp = msg.clone();
            resp.version = ver;
            resp.set_string(TAG_DECISIONS, &dstr);
            resp.set_i64(TAG_TOTAL, total);
            resp.set_u64(TAG_COUNT, g.orders.len() as u64);
            Ok(HandlerOutput {
                message: resp,
                decision: Some(HandlerDecisionMeta {
                    replay_input: replay_in,
                    result_digest: sha256(format!("{dstr}|{total}").as_bytes()),
                    detail: "apply".into(),
                }),
            })
        }),
    );

    let st_s = Arc::clone(&st);
    srv.register_unary(
        "worker.stats",
        Arc::new(move |_ctx, msg| {
            let g = st_s.lock().map_err(|_| RpcV2Error::Protocol("poisoned".into()))?;
            let mut r = msg.clone();
            r.version = ver;
            r.set_u64(TAG_COUNT, g.orders.len() as u64);
            r.set_i64(TAG_TOTAL, g.orders.values().copied().sum());
            r.set_u64(TAG_STREAM_N, g.applies);
            Ok(HandlerOutput::plain(r))
        }),
    );

    let hits_n = hits_counter;
    srv.register_unary(
        "worker.side_effect",
        Arc::new(move |ctx, msg| {
            if let Some(d) = &seen_deadline {
                d.store(ctx.deadline.deadline_ms, Ordering::SeqCst);
            }
            if let Some(delay) = msg.get_u64(TAG_DELAY_MS)? {
                let mut waited = 0u64;
                while waited < delay {
                    if ctx.cancel.is_cancelled() {
                        if let Some(sc) = &seen_cancel {
                            sc.store(true, Ordering::SeqCst);
                        }
                        return Err(RpcV2Error::Cancelled);
                    }
                    let t = now_unix_ms();
                    if ctx.deadline.is_expired(t) {
                        return Err(RpcV2Error::DeadlineExceeded {
                            deadline_ms: ctx.deadline.deadline_ms,
                            observed_ms: t,
                        });
                    }
                    thread::sleep(Duration::from_millis(10));
                    waited += 10;
                }
            }
            let n = hits_n.as_ref().map_or(1, |h| h.fetch_add(1, Ordering::SeqCst) + 1);
            let mut r = msg.clone();
            r.version = ver;
            r.set_u64(TAG_COUNT, n);
            Ok(HandlerOutput::plain(r))
        }),
    );

    srv.register_stream(
        "worker.stream",
        Arc::new(move |ctx, msg, emit| {
            let n = msg.get_u64(TAG_STREAM_N)?.unwrap_or(0);
            let delay = msg.get_u64(TAG_DELAY_MS)?.unwrap_or(0);
            for i in 0..n {
                if ctx.cancel.is_cancelled() {
                    return Err(RpcV2Error::Cancelled);
                }
                if delay > 0 {
                    thread::sleep(Duration::from_millis(delay));
                }
                let mut item = VersionedMessage::new(ver);
                item.set_u64(TAG_ITEM, i);
                emit(item)?;
            }
            Ok(())
        }),
    );

    Arc::new(srv)
}

fn make_service(upstream: ProviderEndpoint, ver: SchemaVersion, trace: TraceCollector, retry: RetryPolicy) -> Arc<RpcV2Server> {
    let client = Arc::new(RpcV2Client::connect(
        upstream,
        ClientConfig {
            retry_policy: retry,
            io_timeout: Duration::from_millis(350),
            trace: Some(trace.clone()),
        },
    ));
    let mut srv = RpcV2Server::new(ver).with_trace_collector(trace.clone());

    let c1 = Arc::clone(&client);
    let t1 = trace.clone();
    srv.register_unary(
        "order.import",
        Arc::new(move |ctx, msg| {
            let key = msg.get_string(TAG_REQ_ID)?;
            let child_trace = ctx.trace.child(t1.alloc_span_id());
            let mut feats = FEATURE_OPT_TRACE;
            if ctx.ownership.is_some() {
                feats |= FEATURE_OPT_OWNERSHIP;
            }
            let dl = ctx.deadline.narrow(now_unix_ms().saturating_add(10_000));
            let resp = c1.call(
                "worker.apply",
                feats,
                IdempotencyClass::IdempotentWrite,
                key,
                ctx.ownership.cloned(),
                dl,
                &ctx.cancel,
                child_trace,
                msg.clone(),
            )?;
            Ok(HandlerOutput::plain(resp.result?))
        }),
    );

    let c2 = Arc::clone(&client);
    let t2 = trace.clone();
    srv.register_unary(
        "order.stats",
        Arc::new(move |ctx, msg| {
            let child_trace = ctx.trace.child(t2.alloc_span_id());
            let resp = c2.call(
                "worker.stats",
                FEATURE_OPT_TRACE,
                IdempotencyClass::IdempotentRead,
                None,
                None,
                ctx.deadline,
                &ctx.cancel,
                child_trace,
                msg.clone(),
            )?;
            Ok(HandlerOutput::plain(resp.result?))
        }),
    );

    let c3 = Arc::clone(&client);
    let t3 = trace.clone();
    srv.register_unary(
        "order.slow_op",
        Arc::new(move |ctx, msg| {
            let child_trace = ctx.trace.child(t3.alloc_span_id());
            // Deliberately try to widen deadline to +10s; Deadline::narrow must clamp to parent.
            let dl = ctx.deadline.narrow(now_unix_ms().saturating_add(10_000));
            let resp = c3.call(
                "worker.side_effect",
                FEATURE_OPT_TRACE,
                IdempotencyClass::IdempotentRead,
                None,
                None,
                dl,
                &ctx.cancel,
                child_trace,
                msg.clone(),
            )?;
            Ok(HandlerOutput::plain(resp.result?))
        }),
    );

    let c4 = Arc::clone(&client);
    let t4 = trace;
    srv.register_stream(
        "order.stream",
        Arc::new(move |ctx, msg, emit| {
            let child_trace = ctx.trace.child(t4.alloc_span_id());
            c4.call_stream_with(
                "worker.stream",
                FEATURE_OPT_TRACE,
                ctx.deadline,
                ctx.cancel.clone(),
                child_trace,
                msg.clone(),
                emit,
            )
        }),
    );

    Arc::new(srv)
}

fn spawn_adv_role(role: &str, envs: &[(&str, &str)]) -> (Child, SocketAddr, u32) {
    let exe = env::current_exe().expect("current_exe");
    let mut cmd = Command::new(exe);
    cmd.arg("--exact")
        .arg("adv_role_entrypoint")
        .arg("--nocapture")
        .env("SLIME_S08_ADV_ROLE", role)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    for &(k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("spawn");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let (addr, pid) = loop {
        line.clear();
        let n = reader.read_line(&mut line).expect("read READY");
        assert!(n > 0, "role `{role}` exited early");
        if let Some(rest) = line.trim().strip_prefix("READY ") {
            let mut it = rest.split_whitespace();
            let a: SocketAddr = it.next().expect("addr").parse().expect("parse addr");
            let p: u32 = it.next().expect("pid").parse().expect("parse pid");
            break (a, p);
        }
    };
    thread::spawn(move || {
        let mut sink = String::new();
        while reader.read_line(&mut sink).unwrap_or(0) > 0 {
            sink.clear();
        }
    });
    (child, addr, pid)
}

fn stop_adv_role(mut child: Child) {
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"STOP\n");
        let _ = stdin.flush();
    }
    assert!(child.wait().expect("wait").success());
}

#[test]
fn adv_role_entrypoint() {
    let Ok(role) = env::var("SLIME_S08_ADV_ROLE") else {
        return;
    };
    let trace_path = PathBuf::from(env::var("SLIME_S08_ADV_TRACE").expect("trace"));
    match role.as_str() {
        "worker" => {
            let dir = PathBuf::from(env::var("SLIME_S08_ADV_DIR").expect("dir"));
            let ret: u64 = env::var("SLIME_S08_ADV_RET_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(60_000);
            let marker = env::var("SLIME_S08_ADV_CRASH_MARKER").ok().map(PathBuf::from);
            let trace = TraceCollector::new(3);
            let srv = make_worker(&dir, SchemaVersion::new(2, 1), ret, 0, trace.clone(), marker, None, None, None, None);
            let mut tcp = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), srv).expect("bind");
            println!("READY {} {}", tcp.local_addr(), std::process::id());
            std::io::stdout().flush().expect("flush");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            tcp.shutdown();
            trace.save_to_file(&trace_path).expect("save worker trace");
        }
        "service" => {
            let up: SocketAddr = env::var("SLIME_S08_ADV_UP").expect("up").parse().expect("parse");
            let trace = TraceCollector::new(2);
            let worker = ProviderEndpoint::Remote(up);
            let srv = make_service(
                worker,
                SchemaVersion::new(2, 0),
                trace.clone(),
                RetryPolicy { max_attempts: 6, base_backoff_ms: 10, max_backoff_ms: 40 },
            );
            let mut tcp = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), srv).expect("bind");
            println!("READY {} {}", tcp.local_addr(), std::process::id());
            std::io::stdout().flush().expect("flush");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            tcp.shutdown();
            trace.save_to_file(&trace_path).expect("save service trace");
        }
        other => panic!("bad role {other}"),
    }
}

#[test]
fn adv_non_idempotent_and_keyless_write_retry_refusal() {
    let dir = temp_dir("non_idem");
    let hits = Arc::new(AtomicU64::new(0));
    let w = make_worker(&dir, SchemaVersion::new(2, 0), 60_000, 0, TraceCollector::new(3), None, None, None, None, Some(Arc::clone(&hits)));
    let mut tcp = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), w).expect("bind");

    // 1. NonIdempotent with req Reset -> refused, hits=0, resets=1.
    let mut p_req = FaultProxy::start(
        tcp.local_addr(),
        FaultProxyConfig {
            request_faults: vec![ProxyFault::Reset],
            ..FaultProxyConfig::default()
        },
    )
    .expect("proxy");
    let c = RpcV2Client::connect(
        ProviderEndpoint::Remote(p_req.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 5, base_backoff_ms: 5, max_backoff_ms: 10 },
            io_timeout: Duration::from_millis(200),
            trace: None,
        },
    );
    let e1 = c.call(
        "worker.side_effect",
        0,
        IdempotencyClass::NonIdempotent,
        None,
        None,
        Deadline::after(now_unix_ms(), 2_000),
        &CancellationToken::new(),
        TraceContext::root(1, 1),
        VersionedMessage::new(SchemaVersion::new(2, 0)),
    );
    assert!(matches!(e1, Err(RpcV2Error::NonIdempotentRetryRefused { stage: LinkStage::InFlightOrAfterCommit, .. })));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert_eq!(p_req.stats().resets, 1);
    p_req.shutdown();

    // 2. NonIdempotent with post-execution response DropAndReset -> refused, hits==1!
    let mut p_resp = FaultProxy::start(
        tcp.local_addr(),
        FaultProxyConfig {
            on_response: Some(Arc::new(|kind, _| {
                if kind == FrameKind::UnaryResponse {
                    InterceptAction::DropAndReset
                } else {
                    InterceptAction::Forward
                }
            })),
            ..FaultProxyConfig::default()
        },
    )
    .expect("proxy");
    let c_resp = RpcV2Client::connect(
        ProviderEndpoint::Remote(p_resp.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 5, base_backoff_ms: 5, max_backoff_ms: 10 },
            io_timeout: Duration::from_millis(200),
            trace: None,
        },
    );
    let e2 = c_resp.call(
        "worker.side_effect",
        0,
        IdempotencyClass::NonIdempotent,
        None,
        None,
        Deadline::after(now_unix_ms(), 2_000),
        &CancellationToken::new(),
        TraceContext::root(2, 1),
        VersionedMessage::new(SchemaVersion::new(2, 0)),
    );
    assert!(matches!(e2, Err(RpcV2Error::NonIdempotentRetryRefused { .. })));
    assert_eq!(hits.load(Ordering::SeqCst), 1, "must execute at most once");

    // 3. Keyless IdempotentWrite with post-execution DropAndReset -> refused, hits==2 (not 6)!
    let mut m_keyless = VersionedMessage::new(SchemaVersion::new(2, 0));
    m_keyless.set_string(TAG_CSV, "1,100");
    let e3 = c_resp.call(
        "worker.apply",
        0,
        IdempotencyClass::IdempotentWrite,
        None,
        None,
        Deadline::after(now_unix_ms(), 2_000),
        &CancellationToken::new(),
        TraceContext::root(3, 1),
        m_keyless,
    );
    assert!(matches!(e3, Err(RpcV2Error::NonIdempotentRetryRefused { .. })));
    assert_eq!(hits.load(Ordering::SeqCst), 2, "keyless write must not retry");
    p_resp.shutdown();

    // 4. NonIdempotent with response Corrupt -> refused, hits==3!
    let mut p_cor = FaultProxy::start(
        tcp.local_addr(),
        FaultProxyConfig {
            response_faults: vec![ProxyFault::Corrupt],
            ..FaultProxyConfig::default()
        },
    )
    .expect("proxy");
    let c_cor = RpcV2Client::connect(
        ProviderEndpoint::Remote(p_cor.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 4, base_backoff_ms: 5, max_backoff_ms: 10 },
            io_timeout: Duration::from_millis(200),
            trace: None,
        },
    );
    let e4 = c_cor.call(
        "worker.side_effect",
        0,
        IdempotencyClass::NonIdempotent,
        None,
        None,
        Deadline::after(now_unix_ms(), 2_000),
        &CancellationToken::new(),
        TraceContext::root(4, 1),
        VersionedMessage::new(SchemaVersion::new(2, 0)),
    );
    assert!(matches!(e4, Err(RpcV2Error::NonIdempotentRetryRefused { .. })));
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    p_cor.shutdown();

    // 5. IdempotentWrite WITH key + single DropAndReset -> retries and replays (replayed=true, hits==4).
    let dropped_once = Arc::new(AtomicBool::new(false));
    let d_cb = Arc::clone(&dropped_once);
    let mut p_idem = FaultProxy::start(
        tcp.local_addr(),
        FaultProxyConfig {
            on_response: Some(Arc::new(move |kind, _| {
                if kind == FrameKind::UnaryResponse && !d_cb.swap(true, Ordering::SeqCst) {
                    InterceptAction::DropAndReset
                } else {
                    InterceptAction::Forward
                }
            })),
            ..FaultProxyConfig::default()
        },
    )
    .expect("proxy");
    let c_idem = RpcV2Client::connect(
        ProviderEndpoint::Remote(p_idem.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 3, base_backoff_ms: 5, max_backoff_ms: 10 },
            io_timeout: Duration::from_millis(200),
            trace: None,
        },
    );
    let mut m_keyed = VersionedMessage::new(SchemaVersion::new(2, 0));
    m_keyed.set_string(TAG_CSV, "2,200");
    let ok = c_idem
        .call(
            "worker.apply",
            0,
            IdempotencyClass::IdempotentWrite,
            Some("keyed-1".into()),
            None,
            Deadline::after(now_unix_ms(), 2_000),
            &CancellationToken::new(),
            TraceContext::root(5, 1),
            m_keyed,
        )
        .expect("must recover");
    assert!(ok.replayed);
    assert_eq!(hits.load(Ordering::SeqCst), 4);
    p_idem.shutdown();
    tcp.shutdown();

    // 6. NonIdempotent on BeforeSend (closed port) IS allowed to retry.
    let closed_addr = tcp.local_addr();
    let tc = TraceCollector::new(1);
    let c_closed = RpcV2Client::connect(
        ProviderEndpoint::Remote(closed_addr),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 3, base_backoff_ms: 5, max_backoff_ms: 10 },
            io_timeout: Duration::from_millis(100),
            trace: Some(tc.clone()),
        },
    );
    let e6 = c_closed.call(
        "worker.side_effect",
        0,
        IdempotencyClass::NonIdempotent,
        None,
        None,
        Deadline::after(now_unix_ms(), 2_000),
        &CancellationToken::new(),
        TraceContext::root(6, 1),
        VersionedMessage::new(SchemaVersion::new(2, 0)),
    );
    assert!(matches!(e6, Err(RpcV2Error::RetryExhausted { attempts: 3, .. })));
    let retries = tc
        .snapshot()
        .events
        .iter()
        .filter(|e| e.kind == TraceEventKind::ClientRetry)
        .count();
    assert_eq!(retries, 2);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_schema_mismatch_forward_compat_and_unknown_tlv_3hop() {
    let dir = temp_dir("schema_3hop");
    let tc_w = TraceCollector::new(3);
    let tc_s = TraceCollector::new(2);
    let tc_c = TraceCollector::new(1);
    let w = make_worker(&dir, SchemaVersion::new(2, 1), 60_000, 0x0001_0000, tc_w.clone(), None, None, None, None, None);
    let mut tcp_w = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), w).expect("bind w");
    let s = make_service(ProviderEndpoint::Remote(tcp_w.local_addr()), SchemaVersion::new(2, 0), tc_s.clone(), RetryPolicy::default());
    let mut tcp_s = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), s).expect("bind s");
    let c = RpcV2Client::connect(
        ProviderEndpoint::Remote(tcp_s.local_addr()),
        ClientConfig { trace: Some(tc_c.clone()), ..ClientConfig::default() },
    );

    // Major mismatch 1.0 & 3.0 rejected.
    for maj in [1u16, 3u16] {
        let err = c
            .call(
                "order.stats",
                0,
                IdempotencyClass::IdempotentRead,
                None,
                None,
                Deadline::after(now_unix_ms(), 2_000),
                &CancellationToken::new(),
                TraceContext::root(u128::from(maj), tc_c.alloc_span_id()),
                VersionedMessage::new(SchemaVersion::new(maj, 0)),
            )
            .expect("resp")
            .result
            .expect_err("major mismatch");
        assert!(matches!(err, RpcV2Error::SchemaIncompatible { .. }));
    }

    // Supported required feature passes on worker directly; unknown required feature rejected.
    let c_w = RpcV2Client::connect(ProviderEndpoint::Remote(tcp_w.local_addr()), ClientConfig::default());
    assert!(c_w
        .call(
            "worker.stats",
            0x0001_0000,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 2_000),
            &CancellationToken::new(),
            TraceContext::root(10, 1),
            VersionedMessage::new(SchemaVersion::new(2, 0)),
        )
        .expect("resp")
        .result
        .is_ok());
    let bad_req = c_w
        .call(
            "worker.stats",
            0x8001_0000,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 2_000),
            &CancellationToken::new(),
            TraceContext::root(11, 1),
            VersionedMessage::new(SchemaVersion::new(2, 0)),
        )
        .expect("resp")
        .result
        .expect_err("unknown required feature");
    assert_eq!(bad_req, RpcV2Error::UnknownRequiredFeature(0x8000_0000));

    // Forward-compat v2.9 + all optional bits + arbitrary binary unknown TLV & empty TLV across 3 hops.
    let mut m = VersionedMessage::new(SchemaVersion::new(2, 9));
    m.set_string(TAG_REQ_ID, "tlv-1");
    m.set_string(TAG_CSV, "10,400");
    m.set_field(TAG_UNKNOWN_BIN, vec![0x00, 0xFF, 0x80, 0x01, 0x42]);
    m.set_field(TAG_UNKNOWN_EMPTY, Vec::new());
    let resp = c
        .call(
            "order.import",
            0x0000_FFFF,
            IdempotencyClass::IdempotentWrite,
            Some("tlv-1".into()),
            None,
            Deadline::after(now_unix_ms(), 2_000),
            &CancellationToken::new(),
            TraceContext::root(12, tc_c.alloc_span_id()),
            m,
        )
        .expect("resp")
        .result
        .expect("ok");
    assert_eq!(resp.get_field(TAG_UNKNOWN_BIN), Some(&[0x00, 0xFF, 0x80, 0x01, 0x42][..]));
    assert_eq!(resp.get_field(TAG_UNKNOWN_EMPTY), Some(&[][..]));

    tcp_s.shutdown();
    tcp_w.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_probe_duplicate_tlv_tags() {
    let mut msg = VersionedMessage::new(SchemaVersion::new(2, 0));
    msg.fields.push((1, b"legit".to_vec()));
    msg.fields.push((1, b"evil".to_vec()));
    let wire = msg.encode();
    let dec = VersionedMessage::decode(&wire);
    assert!(
        dec.is_err(),
        "DEFECT: VersionedMessage::decode silently accepts duplicate TLV tag 1: {dec:?}"
    );
}

#[test]
fn adv_probe_client_rejects_mismatched_server_major_and_zero_req_id() {
    // Fake server replying with schema major 3.0 to a 2.0 request.
    let l1 = TcpListener::bind("127.0.0.1:0").expect("bind");
    let a1 = l1.local_addr().expect("addr");
    let h1 = thread::spawn(move || {
        let (mut s, _) = l1.accept().expect("accept");
        let Some((FrameKind::UnaryRequest, body)) = read_frame(&mut s).expect("read") else {
            return;
        };
        let req = RpcV2Request::decode_body(&body).expect("decode");
        let resp = RpcV2Response {
            request_id: req.request_id,
            server_version: SchemaVersion::new(3, 0),
            replayed: false,
            result: Ok(VersionedMessage::new(SchemaVersion::new(3, 0))),
        };
        write_frame(&mut s, FrameKind::UnaryResponse, &resp.encode_body()).expect("write");
    });
    let c1 = RpcV2Client::connect(ProviderEndpoint::Remote(a1), ClientConfig::default());
    let r1 = c1.call(
        "x",
        0,
        IdempotencyClass::IdempotentRead,
        None,
        None,
        Deadline::after(now_unix_ms(), 2_000),
        &CancellationToken::new(),
        TraceContext::root(1, 1),
        VersionedMessage::new(SchemaVersion::new(2, 0)),
    );
    h1.join().expect("join");
    let major_ok = matches!(r1, Ok(ref r) if r.server_version.major == 3 && r.result.is_ok());

    // Fake server replying with spoofed request_id=0 and Ok payload.
    let l2 = TcpListener::bind("127.0.0.1:0").expect("bind");
    let a2 = l2.local_addr().expect("addr");
    let h2 = thread::spawn(move || {
        let (mut s, _) = l2.accept().expect("accept");
        let _ = read_frame(&mut s).expect("read");
        let resp = RpcV2Response {
            request_id: 0,
            server_version: SchemaVersion::new(2, 0),
            replayed: false,
            result: Ok(VersionedMessage::new(SchemaVersion::new(2, 0))),
        };
        write_frame(&mut s, FrameKind::UnaryResponse, &resp.encode_body()).expect("write");
    });
    let c2 = RpcV2Client::connect(ProviderEndpoint::Remote(a2), ClientConfig::default());
    let r2 = c2.call(
        "x",
        0,
        IdempotencyClass::IdempotentRead,
        None,
        None,
        Deadline::after(now_unix_ms(), 2_000),
        &CancellationToken::new(),
        TraceContext::root(2, 1),
        VersionedMessage::new(SchemaVersion::new(2, 0)),
    );
    h2.join().expect("join");
    let zero_ok = matches!(r2, Ok(ref r) if r.request_id == 0 && r.result.is_ok());

    assert!(
        !major_ok && !zero_ok,
        "DEFECT: client accepted incompatible server_version major=3 ({major_ok}) and/or spoofed Ok request_id=0 ({zero_ok})"
    );
}

#[test]
fn adv_crash_before_and_after_commit_around_window_expiry() {
    let dir = temp_dir("crash_window");
    let t1 = dir.join("w1.slmdrp");
    let marker = dir.join("before.ready");

    // 1. Real SIGKILL before commit.
    let (mut w1, w1_addr, _) = spawn_adv_role(
        "worker",
        &[
            ("SLIME_S08_ADV_DIR", dir.to_str().expect("utf8")),
            ("SLIME_S08_ADV_TRACE", t1.to_str().expect("utf8")),
            ("SLIME_S08_ADV_CRASH_MARKER", marker.to_str().expect("utf8")),
            ("SLIME_S08_ADV_RET_MS", "250"),
        ],
    );
    let c1 = RpcV2Client::connect(
        ProviderEndpoint::Remote(w1_addr),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 1, base_backoff_ms: 5, max_backoff_ms: 5 },
            io_timeout: Duration::from_millis(300),
            trace: None,
        },
    );
    let th = thread::spawn(move || {
        let mut m = VersionedMessage::new(SchemaVersion::new(2, 0));
        m.set_string(TAG_CSV, "5,500");
        c1.call("worker.apply", 0, IdempotencyClass::IdempotentWrite, Some("k-pre".into()), None, Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(1, 1), m)
    });
    let wait_end = Instant::now() + Duration::from_secs(3);
    while !marker.exists() && Instant::now() < wait_end {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(marker.exists());
    w1.kill().expect("SIGKILL");
    let _ = w1.wait();
    assert!(th.join().expect("join").is_err());

    // 2. Restart -> commit -> SIGKILL immediately after sync_all with reply dropped.
    let t2 = dir.join("w2.slmdrp");
    let (w2, w2_addr, _) = spawn_adv_role(
        "worker",
        &[
            ("SLIME_S08_ADV_DIR", dir.to_str().expect("utf8")),
            ("SLIME_S08_ADV_TRACE", t2.to_str().expect("utf8")),
            ("SLIME_S08_ADV_RET_MS", "250"),
        ],
    );
    let cell = Arc::new(Mutex::new(Some(w2)));
    let killed = Arc::new(AtomicBool::new(false));
    let cell_cb = Arc::clone(&cell);
    let k_cb = Arc::clone(&killed);
    let mut proxy = FaultProxy::start(
        w2_addr,
        FaultProxyConfig {
            on_response: Some(Arc::new(move |kind, _| {
                if kind == FrameKind::UnaryResponse && !k_cb.swap(true, Ordering::SeqCst) {
                    if let Ok(mut g) = cell_cb.lock() {
                        if let Some(mut p) = g.take() {
                            let _ = p.kill();
                            let _ = p.wait();
                        }
                    }
                    return InterceptAction::DropAndReset;
                }
                InterceptAction::Forward
            })),
            ..FaultProxyConfig::default()
        },
    )
    .expect("proxy");
    let c2 = RpcV2Client::connect(
        ProviderEndpoint::Remote(proxy.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 1, base_backoff_ms: 5, max_backoff_ms: 5 },
            io_timeout: Duration::from_millis(300),
            trace: None,
        },
    );
    let mut m_post = VersionedMessage::new(SchemaVersion::new(2, 0));
    m_post.set_string(TAG_CSV, "5,500");
    assert!(c2.call("worker.apply", 0, IdempotencyClass::IdempotentWrite, Some("k-post".into()), None, Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(2, 1), m_post.clone()).is_err());
    assert!(killed.load(Ordering::SeqCst));
    proxy.shutdown();

    // Append torn WAL tail.
    let wal_path = dir.join("dedup/dedup.wal");
    let mut wf = OpenOptions::new().append(true).open(&wal_path).expect("open wal");
    wf.write_all(b"SDWL\x00\x00\x00\x80partial").expect("write");
    wf.sync_all().expect("sync");
    drop(wf);

    // 3. Restart within window -> replays k-post with applies==0.
    let t3 = dir.join("w3.slmdrp");
    let (w3, w3_addr, _) = spawn_adv_role(
        "worker",
        &[
            ("SLIME_S08_ADV_DIR", dir.to_str().expect("utf8")),
            ("SLIME_S08_ADV_TRACE", t3.to_str().expect("utf8")),
            ("SLIME_S08_ADV_RET_MS", "500"),
        ],
    );
    let c3 = RpcV2Client::connect(ProviderEndpoint::Remote(w3_addr), ClientConfig::default());
    let rep = c3.call("worker.apply", 0, IdempotencyClass::IdempotentWrite, Some("k-post".into()), None, Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(3, 1), m_post.clone()).expect("replay");
    assert!(rep.replayed);

    // Concurrent conflicting duplicate check on live worker.
    let barrier = Arc::new(Barrier::new(2));
    let mut m_slow = VersionedMessage::new(SchemaVersion::new(2, 0));
    m_slow.set_string(TAG_CSV, "6,100");
    m_slow.set_u64(TAG_DELAY_MS, 80);
    let mut m_conf = VersionedMessage::new(SchemaVersion::new(2, 0));
    m_conf.set_string(TAG_CSV, "6,999");
    let b1 = Arc::clone(&barrier);
    let b2 = Arc::clone(&barrier);
    let h1 = thread::spawn(move || {
        let c = RpcV2Client::connect(ProviderEndpoint::Remote(w3_addr), ClientConfig::default());
        b1.wait();
        c.call("worker.apply", 0, IdempotencyClass::IdempotentWrite, Some("k-race".into()), None, Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(4, 1), m_slow)
    });
    let h2 = thread::spawn(move || {
        let c = RpcV2Client::connect(ProviderEndpoint::Remote(w3_addr), ClientConfig::default());
        b2.wait();
        thread::sleep(Duration::from_millis(15));
        c.call("worker.apply", 0, IdempotencyClass::IdempotentWrite, Some("k-race".into()), None, Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(5, 1), m_conf)
    });
    let r1 = h1.join().expect("h1").expect("r1").result;
    let r2 = h2.join().expect("h2").expect("r2").result;
    let mut ok_n = 0;
    let mut conf_n = 0;
    for r in [r1, r2] {
        match r {
            Ok(_) => ok_n += 1,
            Err(RpcV2Error::IdempotencyConflict { .. }) => conf_n += 1,
            other => panic!("unexpected race result: {other:?}"),
        }
    }
    assert_eq!((ok_n, conf_n), (1, 1));
    stop_adv_role(w3);

    // 4. Sleep past 250ms retention window while down, restart with 250ms retention -> Expired!
    thread::sleep(Duration::from_millis(320));
    let t4 = dir.join("w4.slmdrp");
    let (w4, w4_addr, _) = spawn_adv_role(
        "worker",
        &[
            ("SLIME_S08_ADV_DIR", dir.to_str().expect("utf8")),
            ("SLIME_S08_ADV_TRACE", t4.to_str().expect("utf8")),
            ("SLIME_S08_ADV_RET_MS", "250"),
        ],
    );
    let c4 = RpcV2Client::connect(ProviderEndpoint::Remote(w4_addr), ClientConfig::default());
    let exp = c4.call("worker.apply", 0, IdempotencyClass::IdempotentWrite, Some("k-post".into()), None, Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(6, 1), m_post).expect("resp").result;
    assert!(matches!(exp, Err(RpcV2Error::IdempotencyWindowExpired { .. })));
    let st = c4.call("worker.stats", 0, IdempotencyClass::IdempotentRead, None, None, Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(7, 1), VersionedMessage::new(SchemaVersion::new(2, 0))).expect("stats").result.expect("ok");
    assert_eq!(st.get_u64(TAG_STREAM_N).expect("u64"), Some(0), "expired retry must never re-execute");
    stop_adv_role(w4);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_probe_compaction_cutoff_zero_created_at_bypass() {
    let dir = temp_dir("compact_bypass");
    let store = IdempotencyStore::open(&dir, 50, 16).expect("open");
    let h = sha256(b"payload");
    let g = match store.begin("k-old", h, 1_000_000, 1_000_000).expect("begin") {
        DedupLookup::Execute(g) => g,
        _ => panic!("expected Execute"),
    };
    store.commit(g, b"reply".to_vec(), 1_000_000).expect("commit");
    assert_eq!(store.compact(1_000_100).expect("compact"), 1);

    // Non-zero client_created_ms properly returns Expired.
    assert!(matches!(store.begin("k-old", h, 1_000_000, 1_000_100).expect("begin"), DedupLookup::Expired));
    // client_created_ms == 0 bypasses compacted_cutoff_ms check in transport.rs:172!
    let zero_res = store.begin("k-old", h, 0, 1_000_100).expect("begin");
    let bypassed = matches!(zero_res, DedupLookup::Execute(_));
    drop(zero_res);
    let _ = fs::remove_dir_all(&dir);
    assert!(
        !bypassed,
        "DEFECT: client_created_ms == 0 bypassed compacted_cutoff_ms and returned DedupLookup::Execute (silent re-execution!)"
    );
}

#[test]
fn adv_probe_wal_mid_corruption_and_max_entries() {
    let dir = temp_dir("wal_max");
    let store = IdempotencyStore::open(&dir, 60_000, 2).expect("open");
    for i in 0u64..3 {
        let h = sha256(&i.to_be_bytes());
        let k = format!("k-{i}");
        let g = match store.begin(&k, h, 1_000 + i, 1_000 + i).expect("begin") {
            DedupLookup::Execute(g) => g,
            _ => panic!("expected Execute"),
        };
        store.commit(g, i.to_be_bytes().to_vec(), 1_000 + i).expect("commit");
    }
    assert_eq!(store.compact(1_010).expect("compact"), 1);
    assert_eq!(store.len(), 2);
    assert!(matches!(store.begin("k-0", sha256(&0u64.to_be_bytes()), 1_000, 1_010).expect("begin"), DedupLookup::Expired));
    drop(store);

    // Corrupt a byte in the middle of a fresh WAL (after 1st frame, before 2nd frame).
    let dir2 = temp_dir("wal_mid");
    {
        let s = IdempotencyStore::open(&dir2, 60_000, 16).expect("open");
        for i in 0u64..2 {
            let h = sha256(&i.to_be_bytes());
            let g = match s.begin(&format!("m-{i}"), h, 100 + i, 100 + i).expect("begin") {
                DedupLookup::Execute(g) => g,
                _ => panic!("exec"),
            };
            s.commit(g, b"ok".to_vec(), 100 + i).expect("commit");
        }
    }
    let wp = dir2.join("dedup.wal");
    let mut raw = fs::read(&wp).expect("read");
    let mid = raw.len() / 2;
    raw[mid] ^= 0xFF;
    fs::write(&wp, raw).expect("write");
    let rec = IdempotencyStore::open(&dir2, 60_000, 16).expect("recover");
    assert!(rec.len() <= 1);
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&dir2);
}

#[test]
fn adv_three_process_dup_reorder_partition_storm() {
    let dir = temp_dir("storm3");
    let wt = dir.join("w.slmdrp");
    let st = dir.join("s.slmdrp");

    let (worker, w_addr, w_pid) = spawn_adv_role(
        "worker",
        &[
            ("SLIME_S08_ADV_DIR", dir.to_str().expect("utf8")),
            ("SLIME_S08_ADV_TRACE", wt.to_str().expect("utf8")),
        ],
    );
    let mut p_sw = FaultProxy::start(
        w_addr,
        FaultProxyConfig {
            request_faults: vec![
                ProxyFault::Delay(15),
                ProxyFault::Duplicate,
                ProxyFault::ReorderNextPair,
                ProxyFault::Corrupt,
                ProxyFault::Drop,
                ProxyFault::Reset,
                ProxyFault::Duplicate,
                ProxyFault::ReorderNextPair,
            ],
            response_faults: vec![ProxyFault::Drop, ProxyFault::Corrupt],
            on_response: None,
            flap_every_n: 0,
        },
    )
    .expect("p_sw");
    let (service, s_addr, s_pid) = spawn_adv_role(
        "service",
        &[
            ("SLIME_S08_ADV_UP", &p_sw.local_addr().to_string()),
            ("SLIME_S08_ADV_TRACE", st.to_str().expect("utf8")),
        ],
    );
    let mut p_cs = FaultProxy::start(
        s_addr,
        FaultProxyConfig {
            flap_every_n: 5,
            ..FaultProxyConfig::default()
        },
    )
    .expect("p_cs");

    let c_pid = std::process::id();
    assert!(c_pid != s_pid && s_pid != w_pid && c_pid != w_pid);
    let tc_c = TraceCollector::new(1);
    let client = Arc::new(RpcV2Client::connect(
        ProviderEndpoint::Remote(p_cs.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 7, base_backoff_ms: 10, max_backoff_ms: 40 },
            io_timeout: Duration::from_millis(250),
            trace: Some(tc_c.clone()),
        },
    ));

    // Fire 10 batches including concurrent pairs for ReorderNextPair.
    let mut expected_total = 0i64;
    let mut handles = Vec::new();
    for i in 1u64..=10 {
        let cents = (i as i64) * 100;
        expected_total += cents;
        let c = Arc::clone(&client);
        let tc = tc_c.clone();
        handles.push(thread::spawn(move || {
            let mut m = VersionedMessage::new(SchemaVersion::new(2, 1));
            m.set_string(TAG_REQ_ID, &format!("s-{i}"));
            m.set_string(TAG_CSV, &format!("{i},{cents}\n{},-5", i + 100));
            c.call(
                "order.import",
                FEATURE_OPT_TRACE,
                IdempotencyClass::IdempotentWrite,
                Some(format!("s-{i}")),
                None,
                Deadline::after(now_unix_ms(), 12_000),
                &CancellationToken::new(),
                TraceContext::root(0x5000 + u128::from(i), tc.alloc_span_id()),
                m,
            )
        }));
        if i % 2 == 1 {
            thread::sleep(Duration::from_millis(20));
        }
    }
    for h in handles {
        let resp = h.join().expect("join").expect("batch ok").result.expect("res ok");
        assert!(matches!(resp.get_string(TAG_DECISIONS).expect("utf8").as_deref(), Some("1,3")));
    }

    // Partition outage -> bounded failure -> heal.
    p_cs.set_partition(true);
    let t0 = Instant::now();
    let p_err = client.call(
        "order.stats",
        FEATURE_OPT_TRACE,
        IdempotencyClass::IdempotentRead,
        None,
        None,
        Deadline::after(now_unix_ms(), 450),
        &CancellationToken::new(),
        TraceContext::root(0x5999, tc_c.alloc_span_id()),
        VersionedMessage::new(SchemaVersion::new(2, 0)),
    );
    assert!(matches!(p_err, Err(RpcV2Error::RetryExhausted { .. } | RpcV2Error::DeadlineExceeded { .. })));
    assert!(t0.elapsed() < Duration::from_secs(3));
    p_cs.set_partition(false);

    let stats = client
        .call(
            "order.stats",
            FEATURE_OPT_TRACE,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 5_000),
            &CancellationToken::new(),
            TraceContext::root(0x599A, tc_c.alloc_span_id()),
            VersionedMessage::new(SchemaVersion::new(2, 0)),
        )
        .expect("stats")
        .result
        .expect("ok");
    assert_eq!(stats.get_u64(TAG_COUNT).expect("u64"), Some(10));
    assert_eq!(stats.get_i64(TAG_TOTAL).expect("i64"), Some(expected_total));

    let sws = p_sw.stats();
    let css = p_cs.stats();
    assert!(sws.delayed >= 1 && sws.duplicated >= 2 && sws.reordered >= 1 && sws.corrupted >= 2 && sws.dropped >= 2 && sws.resets >= 1, "sws={sws:?}");
    assert!(css.partition_drops >= 1, "css={css:?}");

    p_cs.shutdown();
    stop_adv_role(service);
    p_sw.shutdown();
    stop_adv_role(worker);

    let merged = UnifiedRecording::merge(&[
        tc_c.snapshot(),
        NodeTraceLog::load_from_file(&st).expect("s"),
        NodeTraceLog::load_from_file(&wt).expect("w"),
    ]);
    assert!(merged.encode_json_summary().contains("\"distinct_pids\":3"));
    let wire = merged.encode_binary();
    assert_eq!(UnifiedRecording::decode_binary(&wire).expect("dec"), merged);
    assert!(matches!(verify_and_replay_offline(&merged, oracle), ReplayVerdict::ExactMatch { .. }));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_two_hop_deadline_and_cancel_propagation() {
    let dir = temp_dir("dl_cancel");
    let seen_cancel = Arc::new(AtomicBool::new(false));
    let seen_deadline = Arc::new(AtomicU64::new(0));
    let w = make_worker(
        &dir,
        SchemaVersion::new(2, 0),
        60_000,
        0,
        TraceCollector::new(3),
        None,
        None,
        Some(Arc::clone(&seen_cancel)),
        Some(Arc::clone(&seen_deadline)),
        None,
    );
    let mut tcp_w = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), w).expect("bind w");
    let s = make_service(ProviderEndpoint::Remote(tcp_w.local_addr()), SchemaVersion::new(2, 0), TraceCollector::new(2), RetryPolicy::default());
    let mut tcp_s = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), s).expect("bind s");
    let c = RpcV2Client::connect(ProviderEndpoint::Remote(tcp_s.local_addr()), ClientConfig::default());

    // 1. 2-hop unary cancel propagation.
    let tok = CancellationToken::new();
    let tok_bg = tok.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        tok_bg.cancel();
    });
    let mut m_slow = VersionedMessage::new(SchemaVersion::new(2, 0));
    m_slow.set_u64(TAG_DELAY_MS, 5_000);
    let t0 = Instant::now();
    let r = c.call(
        "order.slow_op",
        FEATURE_OPT_TRACE,
        IdempotencyClass::IdempotentRead,
        None,
        None,
        Deadline::after(now_unix_ms(), 8_000),
        &tok,
        TraceContext::root(1, 1),
        m_slow,
    );
    assert_eq!(r, Err(RpcV2Error::Cancelled));
    assert!(t0.elapsed() < Duration::from_secs(1));
    let wait_end = Instant::now() + Duration::from_secs(1);
    while !seen_cancel.load(Ordering::SeqCst) && Instant::now() < wait_end {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(seen_cancel.load(Ordering::SeqCst), "cancel did not propagate 2 hops to worker");

    // 2. 2-hop deadline narrowing (service tries +10s, must remain <= parent deadline).
    let parent_dl = Deadline::after(now_unix_ms(), 150);
    let mut m_dl = VersionedMessage::new(SchemaVersion::new(2, 0));
    m_dl.set_u64(TAG_DELAY_MS, 3_000);
    let t1 = Instant::now();
    let dl_res = c.call(
        "order.slow_op",
        FEATURE_OPT_TRACE,
        IdempotencyClass::IdempotentRead,
        None,
        None,
        parent_dl,
        &CancellationToken::new(),
        TraceContext::root(2, 1),
        m_dl,
    );
    assert!(
        matches!(
            dl_res,
            Err(RpcV2Error::DeadlineExceeded { .. })
                | Ok(RpcV2Response {
                    result: Err(RpcV2Error::DeadlineExceeded { .. }),
                    ..
                })
        ),
        "expected DeadlineExceeded, got {dl_res:?}"
    );
    assert!(t1.elapsed() < Duration::from_secs(1));
    let obs = seen_deadline.load(Ordering::SeqCst);
    assert!(obs > 0 && obs <= parent_dl.deadline_ms, "deadline extended: obs={obs} parent={}", parent_dl.deadline_ms);

    // 3. 2-hop streaming cancel propagation.
    let mut s_req = VersionedMessage::new(SchemaVersion::new(2, 0));
    s_req.set_u64(TAG_STREAM_N, 100);
    s_req.set_u64(TAG_DELAY_MS, 25);
    let stok = CancellationToken::new();
    let stok_cb = stok.clone();
    let seen = Arc::new(AtomicU32::new(0));
    let seen_cb = Arc::clone(&seen);
    let t2 = Instant::now();
    let sr = c.call_stream_with(
        "order.stream",
        FEATURE_OPT_TRACE,
        Deadline::after(now_unix_ms(), 5_000),
        stok,
        TraceContext::root(3, 1),
        s_req,
        move |_| {
            if seen_cb.fetch_add(1, Ordering::SeqCst) + 1 >= 2 {
                stok_cb.cancel();
            }
            Ok(())
        },
    );
    assert_eq!(sr, Err(RpcV2Error::Cancelled));
    assert!(seen.load(Ordering::SeqCst) < 10 && t2.elapsed() < Duration::from_secs(1));

    tcp_s.shutdown();
    tcp_w.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_probe_io_timeout_honored_on_silent_server() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let h = thread::spawn(move || {
        if let Ok((_sock, _)) = listener.accept() {
            while !stop_bg.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(20));
            }
        }
    });
    let c = RpcV2Client::connect(
        ProviderEndpoint::Remote(addr),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 1, base_backoff_ms: 5, max_backoff_ms: 5 },
            io_timeout: Duration::from_millis(120),
            trace: None,
        },
    );
    let t0 = Instant::now();
    let res = c.call(
        "silent",
        0,
        IdempotencyClass::IdempotentRead,
        None,
        None,
        Deadline::after(now_unix_ms(), 1_500),
        &CancellationToken::new(),
        TraceContext::root(1, 1),
        VersionedMessage::new(SchemaVersion::new(2, 0)),
    );
    let elapsed = t0.elapsed();
    stop.store(true, Ordering::SeqCst);
    let _ = h.join();
    assert!(
        elapsed < Duration::from_millis(600),
        "DEFECT: round_trip_tcp ignored io_timeout=120ms and hung for {elapsed:?} until deadline (res={res:?})"
    );
}

#[test]
fn adv_probe_precancelled_empty_stream() {
    let mut srv = RpcV2Server::new(SchemaVersion::new(2, 0));
    srv.register_stream("empty", Arc::new(|_ctx, _msg, _emit| Ok(())));
    let c = RpcV2Client::connect(ProviderEndpoint::Local(Arc::new(srv)), ClientConfig::default());
    let req = RpcV2Request {
        request_id: 1,
        features: 0,
        idempotency: IdempotencyClass::IdempotentRead,
        trace: TraceContext::root(1, 1),
        created_at_ms: now_unix_ms(),
        deadline_ms: now_unix_ms() + 2_000,
        method: "empty".into(),
        idempotency_key: None,
        ownership: None,
        message: VersionedMessage::new(SchemaVersion::new(2, 0)),
    };
    let tok = CancellationToken::new();
    tok.cancel();
    // Call dispatch_stream directly (bypasses client entry check).
    let srv_local = c_local_server();
    let res = srv_local.dispatch_stream(&req, tok, &mut |_| Ok(()));
    drop(c);
    assert_eq!(
        res,
        Err(RpcV2Error::Cancelled),
        "DEFECT: dispatch_stream does not check cancel.is_cancelled() on entry (empty stream returned Ok(()))"
    );
}

fn c_local_server() -> RpcV2Server {
    let mut s = RpcV2Server::new(SchemaVersion::new(2, 0));
    s.register_stream("empty", Arc::new(|_ctx, _msg, _emit| Ok(())));
    s
}

#[test]
fn adv_ownership_transfer_double_spend_and_restart_persistence() {
    let dir = temp_dir("own_race");
    let lease = now_unix_ms() + 30_000;
    let mut ledger = OwnershipLedger::new();
    ledger.mint(42, 1, lease).expect("mint");
    let w = make_worker(&dir, SchemaVersion::new(2, 0), 60_000, 0, TraceCollector::new(3), None, Some(ledger), None, None, None);
    let tx = OwnershipTransfer {
        resource_id: 42,
        epoch: 2,
        from_node: 1,
        to_node: 2,
        lease_expires_ms: lease + 10_000,
        payload: b"res-42".to_vec(),
    };
    // 8 threads race the same epoch=2 transfer with 8 DISTINCT idempotency keys.
    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for i in 0..8 {
        let w_c = Arc::clone(&w);
        let t_c = tx.clone();
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let client = RpcV2Client::connect(ProviderEndpoint::Local(w_c), ClientConfig::default());
            let mut m = VersionedMessage::new(SchemaVersion::new(2, 0));
            m.set_string(TAG_CSV, "1,100");
            b.wait();
            client
                .call(
                    "worker.apply",
                    FEATURE_OPT_OWNERSHIP,
                    IdempotencyClass::IdempotentWrite,
                    Some(format!("race-{i}")),
                    Some(t_c),
                    Deadline::after(now_unix_ms(), 3_000),
                    &CancellationToken::new(),
                    TraceContext::root(100 + i, 1),
                    m,
                )
                .expect("rpc")
                .result
        }));
    }
    let (mut ok_n, mut fenced_n) = (0, 0);
    for h in handles {
        match h.join().expect("join") {
            Ok(_) => ok_n += 1,
            Err(RpcV2Error::OwnershipFenced { expected_epoch: 3, got_epoch: 2, owner: 2, .. }) => fenced_n += 1,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!((ok_n, fenced_n), (1, 7));

    // Restart worker from ownership.snap -> replay of epoch=2, wrong from_node, skipped epoch=4,
    // and expired lease MUST all fail with OwnershipFenced.
    drop(w);
    let w2 = make_worker(&dir, SchemaVersion::new(2, 0), 60_000, 0, TraceCollector::new(3), None, None, None, None, None);
    let c2 = RpcV2Client::connect(ProviderEndpoint::Local(w2), ClientConfig::default());
    let bad_cases = [
        tx,
        OwnershipTransfer { resource_id: 42, epoch: 3, from_node: 1, to_node: 3, lease_expires_ms: lease + 20_000, payload: vec![] },
        OwnershipTransfer { resource_id: 42, epoch: 4, from_node: 2, to_node: 3, lease_expires_ms: lease + 20_000, payload: vec![] },
        OwnershipTransfer { resource_id: 42, epoch: 3, from_node: 2, to_node: 3, lease_expires_ms: now_unix_ms().saturating_sub(1), payload: vec![] },
    ];
    for (idx, bad) in bad_cases.into_iter().enumerate() {
        let mut m = VersionedMessage::new(SchemaVersion::new(2, 0));
        m.set_string(TAG_CSV, "2,200");
        let r = c2
            .call(
                "worker.apply",
                FEATURE_OPT_OWNERSHIP,
                IdempotencyClass::IdempotentWrite,
                Some(format!("bad-{idx}")),
                Some(bad),
                Deadline::after(now_unix_ms(), 3_000),
                &CancellationToken::new(),
                TraceContext::root(200 + idx as u128, 1),
                m,
            )
            .expect("rpc")
            .result;
        assert!(matches!(r, Err(RpcV2Error::OwnershipFenced { .. })), "case {idx}: {r:?}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_probe_ownership_rollback_on_failed_handler() {
    let dir = temp_dir("own_rollback");
    let lease = now_unix_ms() + 30_000;
    let mut ledger = OwnershipLedger::new();
    ledger.mint(55, 1, lease).expect("mint");
    let w = make_worker(&dir, SchemaVersion::new(2, 0), 60_000, 0, TraceCollector::new(3), None, Some(ledger), None, None, None);
    let c = RpcV2Client::connect(ProviderEndpoint::Local(w), ClientConfig::default());
    let tx = OwnershipTransfer {
        resource_id: 55,
        epoch: 2,
        from_node: 1,
        to_node: 2,
        lease_expires_ms: lease + 10_000,
        payload: b"res-55".to_vec(),
    };
    let mut bad = VersionedMessage::new(SchemaVersion::new(2, 0));
    bad.set_string(TAG_CSV, "not-valid-csv");
    assert!(c.call("worker.apply", FEATURE_OPT_OWNERSHIP, IdempotencyClass::IdempotentWrite, Some("fail-1".into()), Some(tx.clone()), Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(1, 1), bad).expect("rpc").result.is_err());

    let mut good = VersionedMessage::new(SchemaVersion::new(2, 0));
    good.set_string(TAG_CSV, "1,100");
    let retry = c.call("worker.apply", FEATURE_OPT_OWNERSHIP, IdempotencyClass::IdempotentWrite, Some("fail-1".into()), Some(tx), Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(2, 1), good).expect("rpc").result;
    let _ = fs::remove_dir_all(&dir);
    assert!(
        retry.is_ok(),
        "DEFECT: failed handler permanently burned and persisted epoch=2 without rollback: {retry:?}"
    );
}

#[test]
fn adv_probe_ownership_epoch_max_saturation() {
    let now = now_unix_ms();
    let lease = now + 60_000;
    // Construct a persisted ledger with epoch = u64::MAX directly via binary format.
    let mut body = Vec::new();
    body.extend_from_slice(&1u32.to_be_bytes());
    body.extend_from_slice(&99u64.to_be_bytes());
    body.extend_from_slice(&u64::MAX.to_be_bytes());
    body.extend_from_slice(&1u32.to_be_bytes());
    body.extend_from_slice(&lease.to_be_bytes());
    let mut snap = Vec::new();
    snap.extend_from_slice(b"SOWN");
    snap.extend_from_slice(&(body.len() as u32).to_be_bytes());
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in &body {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    snap.extend_from_slice(&(((h >> 32) ^ h) as u32).to_be_bytes());
    snap.extend_from_slice(&body);
    let mut ledger = OwnershipLedger::decode(&snap).expect("decode");

    let tx = OwnershipTransfer {
        resource_id: 99,
        epoch: u64::MAX,
        from_node: 1,
        to_node: 2,
        lease_expires_ms: lease + 10_000,
        payload: vec![],
    };
    let r = ledger.apply_transfer(&tx, now);
    assert!(
        r.is_err(),
        "DEFECT: OwnershipLedger::apply_transfer uses saturating_add(1), allowing epoch=u64::MAX reuse/double-spend: {r:?}"
    );
}

#[test]
fn adv_probe_missing_downstream_trace_and_tamper_inconclusive() {
    let dir = temp_dir("trace_tamper");
    let tc_c = TraceCollector::new(1);
    let tc_s = TraceCollector::new(2);
    let tc_w = TraceCollector::new(3);
    let w = make_worker(&dir, SchemaVersion::new(2, 0), 60_000, 0, tc_w.clone(), None, None, None, None, None);
    let mut tcp_w = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), w).expect("bind w");
    let s = make_service(ProviderEndpoint::Remote(tcp_w.local_addr()), SchemaVersion::new(2, 0), tc_s.clone(), RetryPolicy::default());
    let mut tcp_s = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), s).expect("bind s");
    let c = RpcV2Client::connect(ProviderEndpoint::Remote(tcp_s.local_addr()), ClientConfig { trace: Some(tc_c.clone()), ..ClientConfig::default() });
    let mut m = VersionedMessage::new(SchemaVersion::new(2, 0));
    m.set_string(TAG_REQ_ID, "t-1");
    m.set_string(TAG_CSV, "1,250");
    assert!(c.call("order.import", FEATURE_OPT_TRACE, IdempotencyClass::IdempotentWrite, Some("t-1".into()), None, Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(0xABCD, tc_c.alloc_span_id()), m).expect("rpc").result.is_ok());
    tcp_s.shutdown();
    tcp_w.shutdown();

    let log_c = tc_c.snapshot();
    let log_s = tc_s.snapshot();
    let log_w = tc_w.snapshot();
    let full = UnifiedRecording::merge(&[log_c.clone(), log_s.clone(), log_w.clone()]);
    assert!(matches!(verify_and_replay_offline(&full, oracle), ReplayVerdict::ExactMatch { .. }));

    // Standard fail-closed checks (must all pass).
    let mut cyc = full.clone();
    if let (Some(a), Some(b)) = (cyc.events.first().map(|e| e.span_id), cyc.events.iter().find(|e| e.parent_span_id != 0).map(|e| e.span_id)) {
        if let Some(ev) = cyc.events.iter_mut().find(|e| e.span_id == a) {
            ev.parent_span_id = b;
        }
    }
    assert!(matches!(verify_and_replay_offline(&cyc, oracle), ReplayVerdict::Inconclusive { .. }));

    let mut dropped = full.clone();
    dropped.dropped_events = 1;
    assert!(matches!(verify_and_replay_offline(&dropped, oracle), ReplayVerdict::Inconclusive { .. }));

    let mut zero_span = full.clone();
    zero_span.events[0].span_id = 0;
    assert!(matches!(verify_and_replay_offline(&zero_span, oracle), ReplayVerdict::Inconclusive { .. }));

    let mut dup_seq = full.clone();
    dup_seq.events[1].node_id = dup_seq.events[0].node_id;
    dup_seq.events[1].causal_seq = dup_seq.events[0].causal_seq;
    assert!(matches!(verify_and_replay_offline(&dup_seq, oracle), ReplayVerdict::Inconclusive { .. }));

    // Adversarial holes in verify_and_replay_offline:
    let mut findings = Vec::new();

    // A. Entire worker log dropped!
    let no_worker = UnifiedRecording::merge(&[log_c.clone(), log_s.clone()]);
    let v_a = verify_and_replay_offline(&no_worker, oracle);
    if !matches!(v_a, ReplayVerdict::Inconclusive { .. }) {
        findings.push(format!("A_missing_worker_log->{v_a:?}"));
    }

    // B. HandlerDecision event dropped!
    let mut no_dec = full.clone();
    no_dec.events.retain(|e| e.kind != TraceEventKind::HandlerDecision);
    let v_b = verify_and_replay_offline(&no_dec, oracle);
    if !matches!(v_b, ReplayVerdict::Inconclusive { .. }) {
        findings.push(format!("B_missing_handler_decision->{v_b:?}"));
    }

    // C. OwnershipTransfer with empty replay_input!
    let mut empty_tx = full.clone();
    let base_ev = empty_tx.events[0].clone();
    empty_tx.events.push(TraceEvent {
        causal_seq: 9999,
        kind: TraceEventKind::OwnershipTransfer,
        replay_input: Vec::new(),
        ..base_ev
    });
    let v_c = verify_and_replay_offline(&empty_tx, oracle);
    if !matches!(v_c, ReplayVerdict::Inconclusive { .. }) {
        findings.push(format!("C_empty_ownership_replay_input->{v_c:?}"));
    }

    // D. Conflicting parent_span_id for same span_id!
    let mut conf_parent = full.clone();
    let root_span = conf_parent
        .events
        .iter()
        .find(|e| e.parent_span_id == 0)
        .expect("root")
        .span_id;
    let mut dup_p = conf_parent
        .events
        .iter()
        .find(|e| e.parent_span_id != 0 && e.parent_span_id != root_span)
        .expect("grandchild")
        .clone();
    dup_p.causal_seq = 9998;
    dup_p.parent_span_id = root_span;
    conf_parent.events.push(dup_p);
    let v_d = verify_and_replay_offline(&conf_parent, oracle);
    if !matches!(v_d, ReplayVerdict::Inconclusive { .. }) {
        findings.push(format!("D_conflicting_parent_span_id->{v_d:?}"));
    }

    // E. Conflicting duplicate WalCommit for same idempotency_key!
    let mut conf_wal = full.clone();
    if let Some(wc) = conf_wal.events.iter().find(|e| e.kind == TraceEventKind::WalCommit).cloned() {
        let mut fake = wc;
        fake.causal_seq = 9997;
        fake.result_digest[0] ^= 0xAA;
        conf_wal.events.insert(0, fake);
        let v_e = verify_and_replay_offline(&conf_wal, oracle);
        if matches!(v_e, ReplayVerdict::ExactMatch { .. }) {
            findings.push(format!("E_conflicting_wal_commit_digest->{v_e:?}"));
        }
    }

    // F. Tampered ClientRecv result_digest mismatching ServerSend!
    let mut bad_recv = full.clone();
    if let Some(cr) = bad_recv.events.iter_mut().find(|e| e.kind == TraceEventKind::ClientRecv) {
        cr.result_digest[0] ^= 0x55;
    }
    let v_f = verify_and_replay_offline(&bad_recv, oracle);
    if matches!(v_f, ReplayVerdict::ExactMatch { .. }) {
        findings.push(format!("F_tampered_client_recv_digest->{v_f:?}"));
    }

    // Unused helper sanity check (encode_frame CRC check).
    let raw_ok = encode_frame(FrameKind::Cancel, &[0, 0, 0, 0, 0, 0, 0, 1]).expect("enc");
    assert_eq!(&raw_ok[0..4], b"SRP2");

    let _ = fs::remove_dir_all(&dir);
    assert!(
        findings.is_empty(),
        "DEFECTS in verify_and_replay_offline (failed to fail closed): {findings:?}"
    );
}

#[test]
fn adv_genuine_one_line_provider_relocation() {
    fn run_workflow(worker: ProviderEndpoint, tc_c: TraceCollector, tid: u128) -> (String, i64, u64, bool, bool, bool) {
        let c = RpcV2Client::connect(worker, ClientConfig { trace: Some(tc_c.clone()), ..ClientConfig::default() });
        let mut m = VersionedMessage::new(SchemaVersion::new(2, 5));
        m.set_string(TAG_CSV, "10,300\n11,450\n10,301\n12,-5");
        m.set_field(TAG_UNKNOWN_BIN, vec![1, 2, 3]);
        let r = c.call("worker.apply", FEATURE_OPT_TRACE, IdempotencyClass::IdempotentWrite, Some("r1".into()), None, Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(tid, tc_c.alloc_span_id()), m).expect("rpc").result.expect("ok");
        let dec = r.get_string(TAG_DECISIONS).expect("utf8").expect("dec");
        let tot = r.get_i64(TAG_TOTAL).expect("i64").expect("tot");
        let cnt = r.get_u64(TAG_COUNT).expect("u64").expect("cnt");
        let kept = r.get_field(TAG_UNKNOWN_BIN) == Some(&[1, 2, 3][..]);

        let mut mc = VersionedMessage::new(SchemaVersion::new(2, 0));
        mc.set_string(TAG_CSV, "10,999");
        let conf = matches!(
            c.call("worker.apply", FEATURE_OPT_TRACE, IdempotencyClass::IdempotentWrite, Some("r1".into()), None, Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(tid + 1, tc_c.alloc_span_id()), mc).expect("rpc").result,
            Err(RpcV2Error::IdempotencyConflict { .. })
        );
        let mut mo = VersionedMessage::new(SchemaVersion::new(2, 0));
        mo.set_string(TAG_CSV, &format!("99,{}", i64::MAX));
        let ovf = matches!(
            c.call("worker.apply", FEATURE_OPT_TRACE, IdempotencyClass::IdempotentWrite, Some("r2".into()), None, Deadline::after(now_unix_ms(), 3_000), &CancellationToken::new(), TraceContext::root(tid + 2, tc_c.alloc_span_id()), mo).expect("rpc").result,
            Err(RpcV2Error::Remote { ref code, .. }) if code == "422"
        );
        (dec, tot, cnt, kept, conf, ovf)
    }

    let d1 = temp_dir("reloc1");
    let d2 = temp_dir("reloc2");
    let (c1, w1t) = (TraceCollector::new(1), TraceCollector::new(3));
    let w1 = make_worker(&d1, SchemaVersion::new(2, 1), 60_000, 0, w1t.clone(), None, None, None, None, None);
    let local = run_workflow(ProviderEndpoint::Local(w1), c1.clone(), 0x700);
    let rec1 = UnifiedRecording::merge(&[c1.snapshot(), w1t.snapshot()]);
    assert!(matches!(verify_and_replay_offline(&rec1, oracle), ReplayVerdict::ExactMatch { .. }));

    let (c2, w2t) = (TraceCollector::new(1), TraceCollector::new(3));
    let w2 = make_worker(&d2, SchemaVersion::new(2, 1), 60_000, 0, w2t.clone(), None, None, None, None, None);
    let mut tcp = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), w2).expect("bind");
    let remote = run_workflow(ProviderEndpoint::Remote(tcp.local_addr()), c2.clone(), 0x800);
    tcp.shutdown();
    let rec2 = UnifiedRecording::merge(&[c2.snapshot(), w2t.snapshot()]);
    assert!(matches!(verify_and_replay_offline(&rec2, oracle), ReplayVerdict::ExactMatch { .. }));

    assert_eq!(local, ("1,1,4,3".into(), 750, 2, true, true, true));
    assert_eq!(local, remote);
    let _ = fs::remove_dir_all(&d1);
    let _ = fs::remove_dir_all(&d2);
}

#[test]
fn adv_probe_linux_50ms_poll_aborts_healthy_120ms_rpc() {
    let dir = temp_dir("poll50");
    let w = make_worker(
        &dir,
        SchemaVersion::new(2, 0),
        60_000,
        0,
        TraceCollector::new(3),
        None,
        None,
        None,
        None,
        None,
    );
    let mut tcp = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), w).expect("bind");
    let c = RpcV2Client::connect(
        ProviderEndpoint::Remote(tcp.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 1, base_backoff_ms: 5, max_backoff_ms: 5 },
            io_timeout: Duration::from_millis(2_000),
            trace: None,
        },
    );
    let mut m = VersionedMessage::new(SchemaVersion::new(2, 0));
    m.set_u64(TAG_DELAY_MS, 120);
    let t0 = Instant::now();
    let r = c.call(
        "worker.side_effect",
        0,
        IdempotencyClass::IdempotentRead,
        None,
        None,
        Deadline::after(now_unix_ms(), 3_000),
        &CancellationToken::new(),
        TraceContext::root(1, 1),
        m,
    );
    let elapsed = t0.elapsed();
    tcp.shutdown();
    let _ = fs::remove_dir_all(&dir);
    assert!(
        r.is_ok(),
        "DEFECT: healthy 120ms RPC with io_timeout=2000ms deadline=3000ms aborted after {elapsed:?}: {r:?}"
    );
}
