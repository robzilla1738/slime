//! S08 distributed typed RPC proof suite:
//! - One-line provider relocation (`ProviderEndpoint::Local` -> `ProviderEndpoint::Remote`)
//! - 3 truly independent OS processes (`client`, `service`, `worker`) over loopback TCP
//!   implementing the split `order_service` workflow with W05 fault classes
//! - Real `SIGKILL` before and after WAL `sync_all` commit + torn tail + window expiry
//! - Schema evolution (v1/v2 compat, unknown TLV preservation, major & required-feature rejection)
//! - Streaming typed RPC, deadline & cancellation propagation, non-idempotent retry refusal
//! - Explicit ownership transfer double-spend/stale-epoch fencing across restart
//! - Unified cross-machine `SLMDRP01` recording, offline replay, and tamper/missing-span checks

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use slime_net::rpc::{
    now_unix_ms, verify_and_replay_offline, CallContext, CancellationToken, ClientConfig, Deadline,
    FaultProxy, FaultProxyConfig, HandlerDecisionMeta, HandlerOutput, IdempotencyClass,
    IdempotencyStore, InterceptAction, LinkStage, NodeTraceLog, OwnershipLedger, OwnershipTransfer,
    ProviderEndpoint, ProxyFault, ReplayVerdict, RetryPolicy, RpcV2Client, RpcV2Error,
    RpcV2Server, SchemaVersion, TcpRpcServer, TraceCollector, TraceContext, TraceEvent,
    TraceEventKind, UnifiedRecording, VersionedMessage, FEATURE_OPT_OWNERSHIP, FEATURE_OPT_TRACE,
    FEATURE_REQUIRED_MASK,
};
use slime_net::sha256;

// TLV tags for the split order_service schema (v2.0 base + v2.1 additive tag 99).
const TAG_REQ_ID: u16 = 1;
const TAG_CSV: u16 = 2;
const TAG_DECISIONS_CSV: u16 = 3;
const TAG_TOTAL_CENTS: u16 = 4;
const TAG_ORDER_COUNT: u16 = 5;
const TAG_STREAM_ITEM: u16 = 6;
const TAG_STREAM_COUNT: u16 = 7;
const TAG_DELAY_MS: u16 = 8;
const TAG_V2_NOTE: u16 = 99;
const TAG_UNKNOWN_EXT: u16 = 4242;

// Order decision codes matching apps/order_service.
const DEC_INSERT: u8 = 1;
const DEC_UNCHANGED: u8 = 2;
const DEC_REJECT_NEG: u8 = 3;
const DEC_REVIEW_CONFLICT: u8 = 4;

fn temp_dir(label: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "slime_s08_{label}_{}_{}",
        std::process::id(),
        now_unix_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp");
    dir
}

type BatchEval = (Vec<u8>, i64, BTreeMap<u64, i64>);

/// Pure order_service decision oracle used both by the worker AND offline trace replay.
fn evaluate_order_batch(existing: &BTreeMap<u64, i64>, rows: &[(u64, i64)]) -> Result<BatchEval, &'static str> {
    let mut staged = existing.clone();
    let mut decisions = Vec::with_capacity(rows.len());
    let mut delta: i64 = 0;
    for &(id, cents) in rows {
        if cents < 0 {
            decisions.push(DEC_REJECT_NEG);
            continue;
        }
        match staged.get(&id).copied() {
            None => {
                delta = delta.checked_add(cents).ok_or("422")?;
                staged.insert(id, cents);
                decisions.push(DEC_INSERT);
            }
            Some(old) if old == cents => decisions.push(DEC_UNCHANGED),
            Some(_) => decisions.push(DEC_REVIEW_CONFLICT),
        }
    }
    let total = existing
        .values()
        .try_fold(0i64, |acc, &v| acc.checked_add(v))
        .and_then(|base| base.checked_add(delta))
        .ok_or("422")?;
    Ok((decisions, total, staged))
}

fn parse_csv_rows(csv: &str) -> Result<Vec<(u64, i64)>, &'static str> {
    let mut out = Vec::new();
    for line in csv.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((id_s, cents_s)) = trimmed.split_once(',') else {
            return Err("400");
        };
        let id = id_s.parse::<u64>().map_err(|_| "400")?;
        let cents = cents_s.parse::<i64>().map_err(|_| "400")?;
        out.push((id, cents));
    }
    if out.is_empty() {
        return Err("400");
    }
    Ok(out)
}

fn encode_replay_input(existing: &BTreeMap<u64, i64>, rows: &[(u64, i64)]) -> Vec<u8> {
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

fn offline_order_oracle(ev: &TraceEvent) -> Option<[u8; 32]> {
    if ev.method != "worker.apply_order" && ev.method != "order.import" {
        return None;
    }
    let buf = &ev.replay_input;
    if buf.len() < 8 {
        return None;
    }
    let mut pos = 0usize;
    let ex_len = u32::from_be_bytes(buf[pos..pos + 4].try_into().ok()?) as usize;
    pos += 4;
    let mut existing = BTreeMap::new();
    for _ in 0..ex_len {
        let k = u64::from_be_bytes(buf.get(pos..pos + 8)?.try_into().ok()?);
        let v = i64::from_be_bytes(buf.get(pos + 8..pos + 16)?.try_into().ok()?);
        existing.insert(k, v);
        pos += 16;
    }
    let row_len = u32::from_be_bytes(buf.get(pos..pos + 4)?.try_into().ok()?) as usize;
    pos += 4;
    let mut rows = Vec::with_capacity(row_len);
    for _ in 0..row_len {
        let k = u64::from_be_bytes(buf.get(pos..pos + 8)?.try_into().ok()?);
        let v = i64::from_be_bytes(buf.get(pos + 8..pos + 16)?.try_into().ok()?);
        rows.push((k, v));
        pos += 16;
    }
    let (decs, total, _) = evaluate_order_batch(&existing, &rows).ok()?;
    let dec_str = decs.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
    Some(sha256(format!("{dec_str}|{total}").as_bytes()))
}

struct DurableOrderState {
    orders: BTreeMap<u64, i64>,
    non_idempotent_hits: u64,
    apply_count: u64,
    orders_wal_path: PathBuf,
}

impl DurableOrderState {
    fn open(dir: &Path) -> Self {
        let orders_wal_path = dir.join("orders.wal");
        let mut orders = BTreeMap::new();
        if let Ok(text) = fs::read_to_string(&orders_wal_path) {
            for line in text.lines() {
                if let Some((k_s, v_s)) = line.split_once(',') {
                    if let (Ok(k), Ok(v)) = (k_s.parse::<u64>(), v_s.parse::<i64>()) {
                        orders.insert(k, v);
                    }
                }
            }
        }
        Self {
            orders,
            non_idempotent_hits: 0,
            apply_count: 0,
            orders_wal_path,
        }
    }

    fn persist_new_orders(&self, inserted: &[(u64, i64)]) -> Result<(), RpcV2Error> {
        if inserted.is_empty() {
            return Ok(());
        }
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.orders_wal_path)
            .map_err(|e| RpcV2Error::Protocol(format!("open orders.wal: {e}")))?;
        for &(id, cents) in inserted {
            writeln!(f, "{id},{cents}")
                .map_err(|e| RpcV2Error::Protocol(format!("write orders.wal: {e}")))?;
        }
        f.sync_all()
            .map_err(|e| RpcV2Error::Protocol(format!("sync orders.wal: {e}")))?;
        Ok(())
    }

    fn total_cents(&self) -> i64 {
        self.orders.values().copied().sum()
    }
}

fn build_worker_server(
    state_dir: &Path,
    schema_version: SchemaVersion,
    retention_ms: u64,
    trace: TraceCollector,
    crash_marker_before_commit: Option<PathBuf>,
    ledger_init: Option<OwnershipLedger>,
) -> Arc<RpcV2Server> {
    let dedup = IdempotencyStore::open(state_dir.join("dedup"), retention_ms, 64).expect("open dedup");
    let state = Arc::new(Mutex::new(DurableOrderState::open(state_dir)));
    let ledger_path = state_dir.join("ownership.snap");
    let ledger = if ledger_path.exists() {
        let bytes = fs::read(&ledger_path).expect("read ownership.snap");
        OwnershipLedger::decode(&bytes).expect("decode ownership.snap")
    } else {
        ledger_init.unwrap_or_default()
    };
    let ledger = Arc::new(Mutex::new(ledger));
    let mut server = RpcV2Server::new(schema_version)
        .with_idempotency_store(Arc::clone(&dedup))
        .with_ownership_ledger(Arc::clone(&ledger), Some(ledger_path))
        .with_trace_collector(trace);

    let st = Arc::clone(&state);
    server.register_unary(
        "worker.apply_order",
        Arc::new(move |ctx: &CallContext<'_>, msg: &VersionedMessage| {
            let csv = msg
                .get_string(TAG_CSV)?
                .ok_or(RpcV2Error::Remote {
                    code: "400".into(),
                    message: "missing csv".into(),
                })?;
            let rows = parse_csv_rows(&csv).map_err(|code| RpcV2Error::Remote {
                code: code.into(),
                message: "invalid csv".into(),
            })?;
            if let Some(marker) = &crash_marker_before_commit {
                let _ = fs::write(marker, "ready_before_commit");
                thread::sleep(Duration::from_secs(10));
            }
            if ctx.cancel.is_cancelled() {
                return Err(RpcV2Error::Cancelled);
            }
            let mut guard = st
                .lock()
                .map_err(|_| RpcV2Error::Protocol("state poisoned".into()))?;
            let (decs, total, staged) =
                evaluate_order_batch(&guard.orders, &rows).map_err(|code| RpcV2Error::Remote {
                    code: code.into(),
                    message: "total overflow".into(),
                })?;
            let inserted: Vec<(u64, i64)> = rows
                .iter()
                .zip(decs.iter())
                .filter_map(|(&row, &d)| if d == DEC_INSERT { Some(row) } else { None })
                .collect();
            guard.persist_new_orders(&inserted)?;
            let replay_input = encode_replay_input(&guard.orders, &rows);
            guard.orders = staged;
            guard.apply_count += 1;

            let dec_str = decs.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
            let digest = sha256(format!("{dec_str}|{total}").as_bytes());
            let mut resp = VersionedMessage::new(schema_version);
            resp.set_string(TAG_DECISIONS_CSV, &dec_str);
            resp.set_i64(TAG_TOTAL_CENTS, total);
            resp.set_u64(TAG_ORDER_COUNT, guard.orders.len() as u64);
            // Echo any unknown additive field verbatim (proves forward-compat preservation).
            if let Some(ext) = msg.get_field(TAG_UNKNOWN_EXT) {
                resp.set_field(TAG_UNKNOWN_EXT, ext.to_vec());
            }
            if let Some(note) = msg.get_field(TAG_V2_NOTE) {
                resp.set_field(TAG_V2_NOTE, note.to_vec());
            }
            Ok(HandlerOutput {
                message: resp,
                decision: Some(HandlerDecisionMeta {
                    replay_input,
                    result_digest: digest,
                    detail: "order_batch".into(),
                }),
            })
        }),
    );

    let st_read = Arc::clone(&state);
    server.register_unary(
        "worker.stats",
        Arc::new(move |_ctx: &CallContext<'_>, _msg: &VersionedMessage| {
            let guard = st_read
                .lock()
                .map_err(|_| RpcV2Error::Protocol("state poisoned".into()))?;
            let mut resp = VersionedMessage::new(schema_version);
            resp.set_u64(TAG_ORDER_COUNT, guard.orders.len() as u64);
            resp.set_i64(TAG_TOTAL_CENTS, guard.total_cents());
            resp.set_u64(TAG_STREAM_COUNT, guard.apply_count);
            resp.set_u64(TAG_DELAY_MS, guard.non_idempotent_hits);
            Ok(HandlerOutput::plain(resp))
        }),
    );

    let st_non = Arc::clone(&state);
    server.register_unary(
        "worker.charge_non_idempotent",
        Arc::new(move |_ctx: &CallContext<'_>, _msg: &VersionedMessage| {
            let mut guard = st_non
                .lock()
                .map_err(|_| RpcV2Error::Protocol("state poisoned".into()))?;
            guard.non_idempotent_hits += 1;
            let mut resp = VersionedMessage::new(schema_version);
            resp.set_u64(TAG_ORDER_COUNT, guard.non_idempotent_hits);
            Ok(HandlerOutput::plain(resp))
        }),
    );

    server.register_stream(
        "worker.stream_items",
        Arc::new(move |ctx: &CallContext<'_>, msg: &VersionedMessage, emit| {
            let count = msg.get_u64(TAG_STREAM_COUNT)?.unwrap_or(0);
            let delay_ms = msg.get_u64(TAG_DELAY_MS)?.unwrap_or(0);
            for i in 0..count {
                if ctx.cancel.is_cancelled() {
                    return Err(RpcV2Error::Cancelled);
                }
                if delay_ms > 0 {
                    thread::sleep(Duration::from_millis(delay_ms));
                }
                let mut item = VersionedMessage::new(schema_version);
                item.set_u64(TAG_STREAM_ITEM, i);
                emit(item)?;
            }
            Ok(())
        }),
    );

    Arc::new(server)
}

fn build_service_server(
    worker_endpoint: ProviderEndpoint,
    schema_version: SchemaVersion,
    trace: TraceCollector,
    retry_policy: RetryPolicy,
) -> Arc<RpcV2Server> {
    let worker_client = Arc::new(RpcV2Client::connect(
        worker_endpoint,
        ClientConfig {
            retry_policy,
            io_timeout: Duration::from_millis(400),
            trace: Some(trace.clone()),
        },
    ));
    let mut server = RpcV2Server::new(schema_version).with_trace_collector(trace.clone());

    let wc = Arc::clone(&worker_client);
    let tc = trace.clone();
    server.register_unary(
        "order.import",
        Arc::new(move |ctx: &CallContext<'_>, msg: &VersionedMessage| {
            let req_id = msg
                .get_string(TAG_REQ_ID)?
                .ok_or(RpcV2Error::Remote {
                    code: "400".into(),
                    message: "missing req_id".into(),
                })?;
            let csv = msg
                .get_string(TAG_CSV)?
                .ok_or(RpcV2Error::Remote {
                    code: "400".into(),
                    message: "missing csv".into(),
                })?;
            let _ = parse_csv_rows(&csv).map_err(|code| RpcV2Error::Remote {
                code: code.into(),
                message: "invalid csv".into(),
            })?;
            let child_trace = ctx.trace.child(tc.alloc_span_id());
            let mut forward = msg.clone();
            // Explicitly forward unknown fields untouched even if service runs v2.0.
            forward.set_string(TAG_REQ_ID, &req_id);
            forward.set_string(TAG_CSV, &csv);
            let resp = wc.call(
                "worker.apply_order",
                FEATURE_OPT_TRACE | if ctx.ownership.is_some() { FEATURE_OPT_OWNERSHIP } else { 0 },
                IdempotencyClass::IdempotentWrite,
                Some(req_id),
                ctx.ownership.cloned(),
                ctx.deadline,
                &ctx.cancel,
                child_trace,
                forward,
            )?;
            let out_msg = resp.result?;
            Ok(HandlerOutput::plain(out_msg))
        }),
    );

    let wc_st = Arc::clone(&worker_client);
    let tc_st = trace.clone();
    server.register_stream(
        "order.stream_items",
        Arc::new(move |ctx: &CallContext<'_>, msg: &VersionedMessage, emit| {
            let child_trace = ctx.trace.child(tc_st.alloc_span_id());
            wc_st.call_stream_with(
                "worker.stream_items",
                FEATURE_OPT_TRACE,
                ctx.deadline,
                ctx.cancel.clone(),
                child_trace,
                msg.clone(),
                emit,
            )
        }),
    );

    let wc_q = Arc::clone(&worker_client);
    let tc_q = trace;
    server.register_unary(
        "order.stats",
        Arc::new(move |ctx: &CallContext<'_>, msg: &VersionedMessage| {
            let child_trace = ctx.trace.child(tc_q.alloc_span_id());
            let resp = wc_q.call(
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

    Arc::new(server)
}

fn spawn_role(role: &str, envs: &[(&str, &str)]) -> (Child, SocketAddr, u32) {
    let exe = env::current_exe().expect("current_exe");
    let mut cmd = Command::new(exe);
    cmd.arg("--exact")
        .arg("s08_role_entrypoint")
        .arg("--nocapture")
        .env("SLIME_S08_ROLE", role)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    for &(k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("spawn child role");
    let stdout = child.stdout.take().expect("child stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let (addr, pid) = loop {
        line.clear();
        let n = reader.read_line(&mut line).expect("read READY line");
        assert!(n > 0, "role `{role}` exited before printing READY");
        if let Some(rest) = line.trim().strip_prefix("READY ") {
            let mut parts = rest.split_whitespace();
            let addr: SocketAddr = parts.next().expect("addr").parse().expect("parse addr");
            let pid: u32 = parts.next().expect("pid").parse().expect("parse pid");
            break (addr, pid);
        }
    };
    // Keep stdout drained so libtest's closing summary never panics with BrokenPipe.
    thread::spawn(move || {
        let mut sink = String::new();
        while reader.read_line(&mut sink).unwrap_or(0) > 0 {
            sink.clear();
        }
    });
    (child, addr, pid)
}

fn stop_child(mut child: Child) {
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"STOP\n");
        let _ = stdin.flush();
    }
    let status = child.wait().expect("wait child");
    assert!(status.success(), "child exited with {status}");
}

#[test]
fn s08_role_entrypoint() {
    let Ok(role) = env::var("SLIME_S08_ROLE") else {
        return;
    };
    let trace_path = PathBuf::from(env::var("SLIME_S08_TRACE").expect("trace path"));
    match role.as_str() {
        "worker" => {
            let state_dir = PathBuf::from(env::var("SLIME_S08_STATE_DIR").expect("state dir"));
            let retention_ms: u64 = env::var("SLIME_S08_RETENTION_MS")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(60_000);
            let crash_marker = env::var("SLIME_S08_CRASH_BEFORE_MARKER").ok().map(PathBuf::from);
            let trace = TraceCollector::new(3);
            let server = build_worker_server(
                &state_dir,
                SchemaVersion::new(2, 1),
                retention_ms,
                trace.clone(),
                crash_marker,
                None,
            );
            let mut tcp = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), server)
                .expect("bind worker");
            println!("READY {} {}", tcp.local_addr(), std::process::id());
            std::io::stdout().flush().expect("flush");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            tcp.shutdown();
            trace.save_to_file(&trace_path).expect("save worker trace");
        }
        "service" => {
            let upstream: SocketAddr = env::var("SLIME_S08_UPSTREAM")
                .expect("upstream")
                .parse()
                .expect("parse upstream");
            let trace = TraceCollector::new(2);
            // Moving worker to another machine is literally this one line:
            let worker = ProviderEndpoint::Remote(upstream);
            let server = build_service_server(
                worker,
                SchemaVersion::new(2, 0),
                trace.clone(),
                RetryPolicy {
                    max_attempts: 5,
                    base_backoff_ms: 15,
                    max_backoff_ms: 60,
                },
            );
            let mut tcp = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), server)
                .expect("bind service");
            println!("READY {} {}", tcp.local_addr(), std::process::id());
            std::io::stdout().flush().expect("flush");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            tcp.shutdown();
            trace.save_to_file(&trace_path).expect("save service trace");
        }
        other => panic!("unknown SLIME_S08_ROLE={other}"),
    }
}

fn run_order_workflow(worker: ProviderEndpoint, trace_client: TraceCollector, trace_id: u128) -> (String, i64, u64) {
    let cancel = CancellationToken::new();
    let deadline = Deadline::after(now_unix_ms(), 5_000);
    let client = RpcV2Client::connect(
        worker,
        ClientConfig {
            retry_policy: RetryPolicy {
                max_attempts: 3,
                base_backoff_ms: 10,
                max_backoff_ms: 40,
            },
            io_timeout: Duration::from_millis(500),
            trace: Some(trace_client.clone()),
        },
    );

    let mut msg = VersionedMessage::new(SchemaVersion::new(2, 1));
    msg.set_string(TAG_REQ_ID, "reloc-1");
    msg.set_string(TAG_CSV, "70,500\n71,1250\n70,501\n73,-50");
    msg.set_string(TAG_UNKNOWN_EXT, "keep-me-v2");
    let resp = client
        .call(
            "worker.apply_order",
            FEATURE_OPT_TRACE,
            IdempotencyClass::IdempotentWrite,
            Some("reloc-1".into()),
            None,
            deadline,
            &cancel,
            TraceContext::root(trace_id, trace_client.alloc_span_id()),
            msg,
        )
        .expect("apply_order")
        .result
        .expect("ok result");
    let dec = resp.get_string(TAG_DECISIONS_CSV).expect("utf8").expect("dec");
    let total = resp.get_i64(TAG_TOTAL_CENTS).expect("i64").expect("total");
    let count = resp.get_u64(TAG_ORDER_COUNT).expect("u64").expect("count");
    assert_eq!(resp.get_string(TAG_UNKNOWN_EXT).expect("utf8").as_deref(), Some("keep-me-v2"));
    (dec, total, count)
}

#[test]
fn one_line_provider_relocation_and_unified_replay() {
    let dir_local = temp_dir("reloc_local");
    let dir_remote = temp_dir("reloc_remote");

    let tc_c1 = TraceCollector::new(1);
    let tc_w1 = TraceCollector::new(3);
    let w1 = build_worker_server(&dir_local, SchemaVersion::new(2, 1), 60_000, tc_w1.clone(), None, None);
    let local_res = run_order_workflow(ProviderEndpoint::Local(w1), tc_c1.clone(), 0x101);
    let rec_local = UnifiedRecording::merge(&[tc_c1.snapshot(), tc_w1.snapshot()]);
    assert!(matches!(
        verify_and_replay_offline(&rec_local, offline_order_oracle),
        ReplayVerdict::ExactMatch { .. }
    ));

    let tc_c2 = TraceCollector::new(1);
    let tc_w2 = TraceCollector::new(3);
    let w2 = build_worker_server(&dir_remote, SchemaVersion::new(2, 1), 60_000, tc_w2.clone(), None, None);
    let mut tcp = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), w2).expect("bind");
    // Exact one-line move from ProviderEndpoint::Local(w1) -> ProviderEndpoint::Remote(tcp.local_addr()).
    let remote_res = run_order_workflow(ProviderEndpoint::Remote(tcp.local_addr()), tc_c2.clone(), 0x102);
    tcp.shutdown();
    let rec_remote = UnifiedRecording::merge(&[tc_c2.snapshot(), tc_w2.snapshot()]);
    assert!(matches!(
        verify_and_replay_offline(&rec_remote, offline_order_oracle),
        ReplayVerdict::ExactMatch { .. }
    ));

    assert_eq!(local_res, ("1,1,4,3".into(), 1750, 2));
    assert_eq!(local_res, remote_res);
    let _ = fs::remove_dir_all(&dir_local);
    let _ = fs::remove_dir_all(&dir_remote);
}

#[test]
fn three_process_tcp_fault_storm_w05_classes_and_unified_replay() {
    let dir = temp_dir("fault_storm");
    let w_trace = dir.join("worker.slmdrp");
    let s_trace = dir.join("service.slmdrp");

    let (worker, w_addr, w_pid) = spawn_role(
        "worker",
        &[
            ("SLIME_S08_STATE_DIR", dir.to_str().expect("utf8")),
            ("SLIME_S08_TRACE", w_trace.to_str().expect("utf8")),
        ],
    );
    // Fault proxy between service and worker injects delay, dup, drop, corrupt, reset, reorder.
    let mut proxy_sw = FaultProxy::start(
        w_addr,
        FaultProxyConfig {
            request_faults: vec![
                ProxyFault::Delay(20),
                ProxyFault::Duplicate,
                ProxyFault::Corrupt,
                ProxyFault::Drop,
                ProxyFault::Reset,
                ProxyFault::ReorderNextPair,
            ],
            response_faults: vec![ProxyFault::Drop],
            on_response: None,
            flap_every_n: 0,
        },
    )
    .expect("start proxy_sw");

    let (service, s_addr, s_pid) = spawn_role(
        "service",
        &[
            ("SLIME_S08_UPSTREAM", &proxy_sw.local_addr().to_string()),
            ("SLIME_S08_TRACE", s_trace.to_str().expect("utf8")),
        ],
    );
    let mut proxy_cs = FaultProxy::start(
        s_addr,
        FaultProxyConfig {
            request_faults: vec![],
            response_faults: vec![],
            on_response: None,
            flap_every_n: 4,
        },
    )
    .expect("start proxy_cs");

    let c_pid = std::process::id();
    assert_ne!(c_pid, s_pid);
    assert_ne!(s_pid, w_pid);
    assert_ne!(c_pid, w_pid);

    let c_trace = TraceCollector::new(1);
    let client = RpcV2Client::connect(
        ProviderEndpoint::Remote(proxy_cs.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy {
                max_attempts: 6,
                base_backoff_ms: 10,
                max_backoff_ms: 40,
            },
            io_timeout: Duration::from_millis(250),
            trace: Some(c_trace.clone()),
        },
    );
    let cancel = CancellationToken::new();

    // Batch 1 exercises delay + duplicate + corrupt + drop + reset + post-commit response drop.
    let mut m1 = VersionedMessage::new(SchemaVersion::new(2, 1));
    m1.set_string(TAG_REQ_ID, "k-batch-1");
    m1.set_string(TAG_CSV, "10,100\n11,250");
    m1.set_string(TAG_V2_NOTE, "preserved-note");
    let r1 = client
        .call(
            "order.import",
            FEATURE_OPT_TRACE,
            IdempotencyClass::IdempotentWrite,
            Some("k-batch-1".into()),
            None,
            Deadline::after(now_unix_ms(), 10_000),
            &cancel,
            TraceContext::root(0xA001, c_trace.alloc_span_id()),
            m1,
        )
        .expect("batch 1 recovered under faults")
        .result
        .expect("batch 1 ok");
    assert_eq!(r1.get_string(TAG_DECISIONS_CSV).expect("utf8").as_deref(), Some("1,1"));
    assert_eq!(r1.get_i64(TAG_TOTAL_CENTS).expect("i64"), Some(350));
    assert_eq!(r1.get_string(TAG_V2_NOTE).expect("utf8").as_deref(), Some("preserved-note"));

    // Concurrent pair triggering ReorderNextPair across two live TCP sockets.
    let c_a = Arc::new(client);
    let c_b = Arc::clone(&c_a);
    let tc_a = c_trace.clone();
    let tc_b = c_trace.clone();
    let h_a = thread::spawn(move || {
        let mut m = VersionedMessage::new(SchemaVersion::new(2, 0));
        m.set_string(TAG_REQ_ID, "k-batch-2");
        m.set_string(TAG_CSV, "12,50");
        c_a.call(
            "order.import",
            FEATURE_OPT_TRACE,
            IdempotencyClass::IdempotentWrite,
            Some("k-batch-2".into()),
            None,
            Deadline::after(now_unix_ms(), 5_000),
            &CancellationToken::new(),
            TraceContext::root(0xA002, tc_a.alloc_span_id()),
            m,
        )
    });
    thread::sleep(Duration::from_millis(30));
    let mut m3 = VersionedMessage::new(SchemaVersion::new(2, 0));
    m3.set_string(TAG_REQ_ID, "k-batch-3");
    m3.set_string(TAG_CSV, "13,100");
    let r3 = c_b
        .call(
            "order.import",
            FEATURE_OPT_TRACE,
            IdempotencyClass::IdempotentWrite,
            Some("k-batch-3".into()),
            None,
            Deadline::after(now_unix_ms(), 5_000),
            &CancellationToken::new(),
            TraceContext::root(0xA003, tc_b.alloc_span_id()),
            m3,
        )
        .expect("batch 3 ok")
        .result
        .expect("batch 3 ok");
    assert_eq!(r3.get_string(TAG_DECISIONS_CSV).expect("utf8").as_deref(), Some("1"));
    let r2 = h_a.join().expect("h_a").expect("batch 2 ok").result.expect("batch 2 ok");
    assert_eq!(r2.get_string(TAG_DECISIONS_CSV).expect("utf8").as_deref(), Some("1"));

    // Idempotency conflict (409 semantics): same key, different payload.
    let mut conflict = VersionedMessage::new(SchemaVersion::new(2, 0));
    conflict.set_string(TAG_REQ_ID, "k-batch-1");
    conflict.set_string(TAG_CSV, "10,999");
    let err_conflict = c_b
        .call(
            "order.import",
            FEATURE_OPT_TRACE,
            IdempotencyClass::IdempotentWrite,
            Some("k-batch-1".into()),
            None,
            Deadline::after(now_unix_ms(), 5_000),
            &cancel,
            TraceContext::root(0xA004, c_trace.alloc_span_id()),
            conflict,
        )
        .expect("rpc envelope")
        .result
        .expect_err("must reject conflicting idempotency key");
    assert!(matches!(err_conflict, RpcV2Error::IdempotencyConflict { .. }));

    // Checked i64 overflow (422).
    let mut overflow = VersionedMessage::new(SchemaVersion::new(2, 0));
    overflow.set_string(TAG_REQ_ID, "k-overflow");
    overflow.set_string(TAG_CSV, &format!("99,{}", i64::MAX));
    let err_ovf = c_b
        .call(
            "order.import",
            FEATURE_OPT_TRACE,
            IdempotencyClass::IdempotentWrite,
            Some("k-overflow".into()),
            None,
            Deadline::after(now_unix_ms(), 5_000),
            &cancel,
            TraceContext::root(0xA005, c_trace.alloc_span_id()),
            overflow,
        )
        .expect("rpc envelope")
        .result
        .expect_err("overflow must fail");
    assert_eq!(err_ovf.code(), "422");

    // Partition outage -> bounded failure -> heal -> exact recovery.
    proxy_cs.set_partition(true);
    let t0 = Instant::now();
    let part_err = c_b
        .call(
            "order.stats",
            FEATURE_OPT_TRACE,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 500),
            &cancel,
            TraceContext::root(0xA006, c_trace.alloc_span_id()),
            VersionedMessage::new(SchemaVersion::new(2, 0)),
        )
        .expect_err("partition must fail");
    assert!(matches!(part_err, RpcV2Error::RetryExhausted { .. } | RpcV2Error::DeadlineExceeded { .. }));
    assert!(t0.elapsed() < Duration::from_secs(3), "recovery wait must be bounded");
    proxy_cs.set_partition(false);

    // Final authoritative totals prove at-most-one effect per idempotency key: 100+250+50+100 = 500.
    let stats = c_b
        .call(
            "order.stats",
            FEATURE_OPT_TRACE,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 5_000),
            &cancel,
            TraceContext::root(0xA007, c_trace.alloc_span_id()),
            VersionedMessage::new(SchemaVersion::new(2, 0)),
        )
        .expect("stats ok")
        .result
        .expect("stats result");
    assert_eq!(stats.get_u64(TAG_ORDER_COUNT).expect("u64"), Some(4));
    assert_eq!(stats.get_i64(TAG_TOTAL_CENTS).expect("i64"), Some(500));

    let sw_stats = proxy_sw.stats();
    let cs_stats = proxy_cs.stats();
    assert!(sw_stats.delayed >= 1, "expected delay: {sw_stats:?}");
    assert!(sw_stats.duplicated >= 1, "expected dup: {sw_stats:?}");
    assert!(sw_stats.corrupted >= 1, "expected corrupt: {sw_stats:?}");
    assert!(sw_stats.dropped >= 2, "expected req+resp drop: {sw_stats:?}");
    assert!(sw_stats.resets >= 1, "expected reset: {sw_stats:?}");
    assert!(sw_stats.reordered >= 1, "expected reorder: {sw_stats:?}");
    assert!(cs_stats.partition_drops >= 1, "expected flap/partition drops: {cs_stats:?}");

    proxy_cs.shutdown();
    stop_child(service);
    proxy_sw.shutdown();
    stop_child(worker);

    // Merge all 3 independent process trace logs into ONE SLMDRP01 archive and replay offline!
    let merged = UnifiedRecording::merge(&[
        c_trace.snapshot(),
        NodeTraceLog::load_from_file(&s_trace).expect("load service trace"),
        NodeTraceLog::load_from_file(&w_trace).expect("load worker trace"),
    ]);
    assert_eq!(merged.node_count, 3);
    let summary = merged.encode_json_summary();
    assert!(summary.contains("\"distinct_pids\":3"), "summary={summary}");
    let wire = merged.encode_binary();
    let decoded = UnifiedRecording::decode_binary(&wire).expect("decode SLMDRP01");
    assert_eq!(decoded, merged);
    match verify_and_replay_offline(&decoded, offline_order_oracle) {
        ReplayVerdict::ExactMatch { events_replayed, spans_verified, traces_verified } => {
            assert!(events_replayed >= 20 && spans_verified >= 10 && traces_verified >= 5);
        }
        other => panic!("expected ExactMatch, got {other:?}"),
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn three_process_sigkill_before_and_after_commit_torn_wal_and_window_expiry() {
    let dir = temp_dir("sigkill");
    let w_trace1 = dir.join("w1.slmdrp");
    let marker = dir.join("before_commit.ready");

    // 1. Real SIGKILL BEFORE WAL commit -> restart -> retry commits cleanly once.
    let (mut w1, w1_addr, _) = spawn_role(
        "worker",
        &[
            ("SLIME_S08_STATE_DIR", dir.to_str().expect("utf8")),
            ("SLIME_S08_TRACE", w_trace1.to_str().expect("utf8")),
            ("SLIME_S08_CRASH_BEFORE_MARKER", marker.to_str().expect("utf8")),
        ],
    );
    let c1 = RpcV2Client::connect(
        ProviderEndpoint::Remote(w1_addr),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 1, base_backoff_ms: 5, max_backoff_ms: 5 },
            io_timeout: Duration::from_millis(200),
            trace: None,
        },
    );
    let req_thread = thread::spawn(move || {
        let mut msg = VersionedMessage::new(SchemaVersion::new(2, 0));
        msg.set_string(TAG_CSV, "50,300");
        c1.call(
            "worker.apply_order",
            0,
            IdempotencyClass::IdempotentWrite,
            Some("crash-before".into()),
            None,
            Deadline::after(now_unix_ms(), 3_000),
            &CancellationToken::new(),
            TraceContext::root(0xB1, 1),
            msg,
        )
    });
    let deadline_wait = Instant::now() + Duration::from_secs(3);
    while !marker.exists() && Instant::now() < deadline_wait {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(marker.exists(), "worker did not reach before-commit point");
    w1.kill().expect("SIGKILL worker before commit");
    let _ = w1.wait();
    assert!(req_thread.join().expect("join").is_err(), "call must fail on SIGKILL");

    // 2. Restart worker cleanly, commit once, intercept UnaryResponse AFTER sync_all,
    //    drop the reply, and SIGKILL worker before client observes the reply!
    let w_trace2 = dir.join("w2.slmdrp");
    let (w2, w2_addr, _) = spawn_role(
        "worker",
        &[
            ("SLIME_S08_STATE_DIR", dir.to_str().expect("utf8")),
            ("SLIME_S08_TRACE", w_trace2.to_str().expect("utf8")),
            ("SLIME_S08_RETENTION_MS", "300"),
        ],
    );
    let w2_cell = Arc::new(Mutex::new(Some(w2)));
    let killed = Arc::new(AtomicBool::new(false));
    let w2_cb = Arc::clone(&w2_cell);
    let killed_cb = Arc::clone(&killed);
    let mut proxy = FaultProxy::start(
        w2_addr,
        FaultProxyConfig {
            request_faults: vec![],
            response_faults: vec![],
            on_response: Some(Arc::new(move |kind, _| {
                if kind == slime_net::rpc::FrameKind::UnaryResponse
                    && !killed_cb.swap(true, Ordering::SeqCst)
                {
                    if let Ok(mut g) = w2_cb.lock() {
                        if let Some(mut proc) = g.take() {
                            let _ = proc.kill();
                            let _ = proc.wait();
                        }
                    }
                    return InterceptAction::DropAndReset;
                }
                InterceptAction::Forward
            })),
            flap_every_n: 0,
        },
    )
    .expect("proxy");

    let c2 = RpcV2Client::connect(
        ProviderEndpoint::Remote(proxy.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 1, base_backoff_ms: 5, max_backoff_ms: 5 },
            io_timeout: Duration::from_millis(500),
            trace: None,
        },
    );
    let mut m_after = VersionedMessage::new(SchemaVersion::new(2, 0));
    m_after.set_string(TAG_CSV, "50,300");
    assert!(
        c2.call(
            "worker.apply_order",
            0,
            IdempotencyClass::IdempotentWrite,
            Some("crash-after".into()),
            None,
            Deadline::after(now_unix_ms(), 3_000),
            &CancellationToken::new(),
            TraceContext::root(0xB2, 1),
            m_after.clone(),
        )
        .is_err(),
        "post-commit reply must be dropped by SIGKILL + DropAndReset"
    );
    assert!(killed.load(Ordering::SeqCst), "worker must have been SIGKILLed post-commit");
    proxy.shutdown();

    // Append torn partial bytes onto dedup.wal simulating an incomplete tail write on power loss.
    let wal_path = dir.join("dedup/dedup.wal");
    let mut f = OpenOptions::new().append(true).open(&wal_path).expect("open wal");
    f.write_all(b"SDWL\x00\x00\x00\xfftorn").expect("write torn tail");
    f.sync_all().expect("sync torn tail");
    drop(f);

    // 3. Restart worker on same directory: torn tail truncated, prior commit replayed (replayed=true)!
    let w_trace3 = dir.join("w3.slmdrp");
    let (w3, w3_addr, _) = spawn_role(
        "worker",
        &[
            ("SLIME_S08_STATE_DIR", dir.to_str().expect("utf8")),
            ("SLIME_S08_TRACE", w_trace3.to_str().expect("utf8")),
            ("SLIME_S08_RETENTION_MS", "300"),
        ],
    );
    let c3 = RpcV2Client::connect(ProviderEndpoint::Remote(w3_addr), ClientConfig::default());
    let replay_resp = c3
        .call(
            "worker.apply_order",
            0,
            IdempotencyClass::IdempotentWrite,
            Some("crash-after".into()),
            None,
            Deadline::after(now_unix_ms(), 3_000),
            &CancellationToken::new(),
            TraceContext::root(0xB3, 1),
            m_after.clone(),
        )
        .expect("retry after restart");
    assert!(replay_resp.replayed, "must replay from durable WAL without re-executing");
    assert_eq!(replay_resp.result.expect("ok").get_i64(TAG_TOTAL_CENTS).expect("i64"), Some(300));

    let stats = c3
        .call(
            "worker.stats",
            0,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 3_000),
            &CancellationToken::new(),
            TraceContext::root(0xB4, 1),
            VersionedMessage::new(SchemaVersion::new(2, 0)),
        )
        .expect("stats")
        .result
        .expect("ok");
    assert_eq!(stats.get_u64(TAG_ORDER_COUNT).expect("u64"), Some(1));
    assert_eq!(stats.get_i64(TAG_TOTAL_CENTS).expect("i64"), Some(300));
    assert_eq!(stats.get_u64(TAG_STREAM_COUNT).expect("u64"), Some(0), "restarted worker must not re-apply");

    // 4. Advance past declared 300ms retention window -> explicit IdempotencyWindowExpired.
    thread::sleep(Duration::from_millis(360));
    let expired = c3
        .call(
            "worker.apply_order",
            0,
            IdempotencyClass::IdempotentWrite,
            Some("crash-after".into()),
            None,
            Deadline::after(now_unix_ms(), 3_000),
            &CancellationToken::new(),
            TraceContext::root(0xB5, 1),
            m_after,
        )
        .expect("rpc envelope")
        .result
        .expect_err("must report expired window");
    assert!(matches!(expired, RpcV2Error::IdempotencyWindowExpired { .. }));

    stop_child(w3);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn schema_evolution_streaming_cancel_deadlines_and_non_idempotent_refusal() {
    let dir = temp_dir("schema_stream");
    let tc_w = TraceCollector::new(3);
    let w = build_worker_server(&dir, SchemaVersion::new(2, 0), 60_000, tc_w, None, None);
    let mut tcp = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), w).expect("bind");

    // 1. Major mismatch rejected; unknown required feature bit rejected; unknown optional allowed.
    let c = RpcV2Client::connect(
        ProviderEndpoint::Remote(tcp.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 3, base_backoff_ms: 5, max_backoff_ms: 10 },
            io_timeout: Duration::from_millis(400),
            trace: None,
        },
    );
    let bad_major = c
        .call(
            "worker.stats",
            0,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 2_000),
            &CancellationToken::new(),
            TraceContext::root(1, 1),
            VersionedMessage::new(SchemaVersion::new(3, 0)),
        )
        .expect("resp")
        .result
        .expect_err("major mismatch");
    assert!(matches!(bad_major, RpcV2Error::SchemaIncompatible { .. }));

    let bad_feat = c
        .call(
            "worker.stats",
            FEATURE_REQUIRED_MASK & 0x0001_0000,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 2_000),
            &CancellationToken::new(),
            TraceContext::root(2, 1),
            VersionedMessage::new(SchemaVersion::new(2, 0)),
        )
        .expect("resp")
        .result
        .expect_err("unknown required feature");
    assert!(matches!(bad_feat, RpcV2Error::UnknownRequiredFeature(0x0001_0000)));

    let opt_ok = c
        .call(
            "worker.stats",
            0x0000_0080, // unknown optional bit
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 2_000),
            &CancellationToken::new(),
            TraceContext::root(3, 1),
            VersionedMessage::new(SchemaVersion::new(2, 5)), // minor forward compat
        )
        .expect("resp")
        .result;
    assert!(opt_ok.is_ok());

    // 2. Streaming typed RPC delivers items 0..5 in exact order.
    let mut s_req = VersionedMessage::new(SchemaVersion::new(2, 0));
    s_req.set_u64(TAG_STREAM_COUNT, 5);
    let items = c
        .call_stream(
            "worker.stream_items",
            FEATURE_OPT_TRACE,
            Deadline::after(now_unix_ms(), 2_000),
            CancellationToken::new(),
            TraceContext::root(4, 1),
            s_req,
        )
        .expect("stream ok");
    let seqs: Vec<u64> = items
        .iter()
        .map(|m| m.get_u64(TAG_STREAM_ITEM).expect("u64").expect("item"))
        .collect();
    assert_eq!(seqs, vec![0, 1, 2, 3, 4]);

    // 3. Mid-stream cancellation propagates upstream and stops promptly.
    let mut slow_req = VersionedMessage::new(SchemaVersion::new(2, 0));
    slow_req.set_u64(TAG_STREAM_COUNT, 100);
    slow_req.set_u64(TAG_DELAY_MS, 25);
    let tok = CancellationToken::new();
    let seen = Arc::new(AtomicU32::new(0));
    let seen_cb = Arc::clone(&seen);
    let tok_cb = tok.clone();
    let start = Instant::now();
    let cancel_res = c.call_stream_with(
        "worker.stream_items",
        FEATURE_OPT_TRACE,
        Deadline::after(now_unix_ms(), 5_000),
        tok,
        TraceContext::root(5, 1),
        slow_req,
        move |_| {
            if seen_cb.fetch_add(1, Ordering::SeqCst) + 1 >= 2 {
                tok_cb.cancel();
            }
            Ok(())
        },
    );
    assert_eq!(cancel_res, Err(RpcV2Error::Cancelled));
    assert!(seen.load(Ordering::SeqCst) < 10);
    assert!(start.elapsed() < Duration::from_secs(1));

    // 4. Expired deadline rejected immediately.
    let dl_err = c.call(
        "worker.stats",
        0,
        IdempotencyClass::IdempotentRead,
        None,
        None,
        Deadline { deadline_ms: now_unix_ms().saturating_sub(1) },
        &CancellationToken::new(),
        TraceContext::root(6, 1),
        VersionedMessage::new(SchemaVersion::new(2, 0)),
    );
    assert!(matches!(dl_err, Err(RpcV2Error::DeadlineExceeded { .. })));

    // 5. Non-idempotent RPC MUST refuse retry after in-flight drop/reset!
    let mut proxy = FaultProxy::start(
        tcp.local_addr(),
        FaultProxyConfig {
            request_faults: vec![ProxyFault::Reset],
            response_faults: vec![],
            on_response: None,
            flap_every_n: 0,
        },
    )
    .expect("proxy");
    let c_non = RpcV2Client::connect(
        ProviderEndpoint::Remote(proxy.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 5, base_backoff_ms: 5, max_backoff_ms: 20 },
            io_timeout: Duration::from_millis(300),
            trace: None,
        },
    );
    let non_err = c_non
        .call(
            "worker.charge_non_idempotent",
            0,
            IdempotencyClass::NonIdempotent,
            None,
            None,
            Deadline::after(now_unix_ms(), 3_000),
            &CancellationToken::new(),
            TraceContext::root(7, 1),
            VersionedMessage::new(SchemaVersion::new(2, 0)),
        )
        .expect_err("must refuse retry");
    assert_eq!(
        non_err,
        RpcV2Error::NonIdempotentRetryRefused {
            method: "worker.charge_non_idempotent".into(),
            stage: LinkStage::InFlightOrAfterCommit,
        }
    );
    assert_eq!(proxy.stats().resets, 1);
    proxy.shutdown();
    tcp.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ownership_transfer_double_spend_prevention_and_recording_tamper_checks() {
    let dir = temp_dir("ownership_tamper");
    let tc_c = TraceCollector::new(1);
    let tc_w = TraceCollector::new(3);
    let mut init_ledger = OwnershipLedger::new();
    let lease = now_unix_ms() + 30_000;
    init_ledger.mint(77, 2, lease).expect("mint resource 77 at node 2 epoch 1");
    // Record genesis mint so offline replay starts from an empty OwnershipLedger with zero hidden state.
    let mint_tx = OwnershipTransfer {
        resource_id: 77,
        epoch: 1,
        from_node: 0,
        to_node: 2,
        lease_expires_ms: lease,
        payload: b"batch-77".to_vec(),
    };
    let mint_bytes = mint_tx.encode();
    tc_w.record(
        0xC0,
        tc_w.alloc_span_id(),
        0,
        TraceEventKind::OwnershipTransfer,
        "ownership.mint",
        None,
        [0u8; 32],
        sha256(&mint_bytes),
        mint_bytes,
        "epoch=1",
    );
    let w =
        build_worker_server(&dir, SchemaVersion::new(2, 0), 60_000, tc_w.clone(), None, Some(init_ledger));
    let client = RpcV2Client::connect(ProviderEndpoint::Local(w), ClientConfig { trace: Some(tc_c.clone()), ..ClientConfig::default() });

    let make_msg = |k: &str| {
        let mut m = VersionedMessage::new(SchemaVersion::new(2, 0));
        m.set_string(TAG_CSV, "90,100");
        m.set_string(TAG_REQ_ID, k);
        m
    };
    let valid_tx = OwnershipTransfer {
        resource_id: 77,
        epoch: 2,
        from_node: 2,
        to_node: 3,
        lease_expires_ms: lease + 30_000,
        payload: b"batch-77".to_vec(),
    };
    assert!(client
        .call(
            "worker.apply_order",
            FEATURE_OPT_OWNERSHIP | FEATURE_OPT_TRACE,
            IdempotencyClass::IdempotentWrite,
            Some("own-1".into()),
            Some(valid_tx.clone()),
            Deadline::after(now_unix_ms(), 3_000),
            &CancellationToken::new(),
            TraceContext::root(0xC1, tc_c.alloc_span_id()),
            make_msg("own-1"),
        )
        .expect("resp")
        .result
        .is_ok());

    // Double-spend / stale epoch from old owner MUST fail with OwnershipFenced.
    let stale_err = client
        .call(
            "worker.apply_order",
            FEATURE_OPT_OWNERSHIP | FEATURE_OPT_TRACE,
            IdempotencyClass::IdempotentWrite,
            Some("own-2".into()),
            Some(valid_tx),
            Deadline::after(now_unix_ms(), 3_000),
            &CancellationToken::new(),
            TraceContext::root(0xC2, tc_c.alloc_span_id()),
            make_msg("own-2"),
        )
        .expect("resp")
        .result
        .expect_err("stale transfer must fail");
    assert!(matches!(stale_err, RpcV2Error::OwnershipFenced { expected_epoch: 3, got_epoch: 2, owner: 3, .. }));

    // Unified recording tamper matrix: missing log, orphan parent, mismatched trace_id, cycle,
    // tampered decision digest, CRC bit flip, truncation, trailing bytes.
    let valid_rec = UnifiedRecording::merge(&[tc_c.snapshot(), tc_w.snapshot()]);
    assert!(matches!(
        verify_and_replay_offline(&valid_rec, offline_order_oracle),
        ReplayVerdict::ExactMatch { .. }
    ));

    let mut incomplete = valid_rec.clone();
    incomplete.coverage_complete = false;
    assert!(matches!(
        verify_and_replay_offline(&incomplete, offline_order_oracle),
        ReplayVerdict::Inconclusive { .. }
    ));

    let mut orphan = valid_rec.clone();
    orphan.events.retain(|e| e.node_id != 1);
    assert!(matches!(
        verify_and_replay_offline(&orphan, offline_order_oracle),
        ReplayVerdict::Inconclusive { .. }
    ));

    let mut bad_trace = valid_rec.clone();
    if let Some(ev) = bad_trace.events.iter_mut().find(|e| e.parent_span_id != 0) {
        ev.trace_id ^= 1;
    }
    assert!(matches!(
        verify_and_replay_offline(&bad_trace, offline_order_oracle),
        ReplayVerdict::Inconclusive { .. }
    ));

    let mut tampered_dec = valid_rec.clone();
    if let Some(ev) = tampered_dec.events.iter_mut().find(|e| e.kind == TraceEventKind::HandlerDecision) {
        ev.result_digest[0] ^= 0xff;
    }
    assert!(matches!(
        verify_and_replay_offline(&tampered_dec, offline_order_oracle),
        ReplayVerdict::Diverged { .. }
    ));

    let mut wire = valid_rec.encode_binary();
    let mut bad_crc = wire.clone();
    let last = bad_crc.len() - 1;
    bad_crc[last] ^= 0x01;
    assert!(UnifiedRecording::decode_binary(&bad_crc).is_err());
    assert!(UnifiedRecording::decode_binary(&wire[..wire.len() - 5]).is_err());
    wire.push(0xAA);
    assert!(UnifiedRecording::decode_binary(&wire).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn r2_regressions_all_eight_round1_review_defects() {
    use slime_net::rpc::protocol::{read_frame, write_frame};
    use slime_net::rpc::{FrameKind, RpcV2Request, RpcV2Response};
    use std::net::TcpListener;

    // 1. Linux EAGAIN / 50ms poll timeout must NOT abort a healthy 120ms RPC,
    //    and ClientConfig::io_timeout MUST abort a stalled RPC before RPC deadline.
    let dir = temp_dir("r2_defects");
    let tc_w = TraceCollector::new(3);
    let mut srv = RpcV2Server::new(SchemaVersion::new(2, 0)).with_trace_collector(tc_w.clone());
    srv.register_unary(
        "slow.op",
        Arc::new(|_ctx, msg| {
            let ms = msg.get_u64(TAG_DELAY_MS)?.unwrap_or(0);
            thread::sleep(Duration::from_millis(ms));
            Ok(HandlerOutput::plain(VersionedMessage::new(SchemaVersion::new(2, 0))))
        }),
    );
    srv.register_stream(
        "empty.stream",
        Arc::new(|_ctx, _msg, _emit| Ok(())),
    );
    let mut tcp = TcpRpcServer::bind("127.0.0.1:0".parse().expect("addr"), Arc::new(srv)).expect("bind");
    let slow_client = RpcV2Client::connect(
        ProviderEndpoint::Remote(tcp.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 1, base_backoff_ms: 5, max_backoff_ms: 5 },
            io_timeout: Duration::from_millis(1_000),
            trace: None,
        },
    );
    let mut m_ok = VersionedMessage::new(SchemaVersion::new(2, 0));
    m_ok.set_u64(TAG_DELAY_MS, 120);
    assert!(slow_client
        .call(
            "slow.op",
            0,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 3_000),
            &CancellationToken::new(),
            TraceContext::root(0xD1, 1),
            m_ok,
        )
        .expect("healthy 120ms RPC must succeed past 50ms poll")
        .result
        .is_ok());

    let short_io_client = RpcV2Client::connect(
        ProviderEndpoint::Remote(tcp.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy { max_attempts: 1, base_backoff_ms: 5, max_backoff_ms: 5 },
            io_timeout: Duration::from_millis(150),
            trace: None,
        },
    );
    let mut m_stall = VersionedMessage::new(SchemaVersion::new(2, 0));
    m_stall.set_u64(TAG_DELAY_MS, 450);
    let t0 = Instant::now();
    let io_err = short_io_client
        .call(
            "slow.op",
            0,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 5_000),
            &CancellationToken::new(),
            TraceContext::root(0xD2, 1),
            m_stall,
        )
        .expect_err("io_timeout must fire before 5s RPC deadline");
    assert!(
        matches!(
            &io_err,
            RpcV2Error::RetryExhausted { attempts: 1, last_error }
                if matches!(last_error.as_ref(), RpcV2Error::LinkLost { .. })
        ),
        "got {io_err:?}"
    );
    assert!(t0.elapsed() < Duration::from_millis(400), "took {:?}", t0.elapsed());

    // 8. Pre-cancelled empty stream returns Cancelled (not Ok(())).
    let precancel = CancellationToken::new();
    precancel.cancel();
    let st_err = slow_client.call_stream(
        "empty.stream",
        0,
        Deadline::after(now_unix_ms(), 2_000),
        precancel,
        TraceContext::root(0xD3, 1),
        VersionedMessage::new(SchemaVersion::new(2, 0)),
    );
    assert_eq!(st_err, Err(RpcV2Error::Cancelled));
    tcp.shutdown();

    // 2. verify_and_replay_offline fails closed on all 6 Round 1 review attacks.
    let tc_c = TraceCollector::new(1);
    let tc_w2 = TraceCollector::new(3);
    let w2 = build_worker_server(&dir.join("w2"), SchemaVersion::new(2, 0), 60_000, tc_w2.clone(), None, None);
    let _ = run_order_workflow(ProviderEndpoint::Local(w2), tc_c.clone(), 0xD4);
    let good = UnifiedRecording::merge(&[tc_c.snapshot(), tc_w2.snapshot()]);
    assert!(matches!(
        verify_and_replay_offline(&good, offline_order_oracle),
        ReplayVerdict::ExactMatch { .. }
    ));

    // A: dropped downstream worker log.
    let only_client = UnifiedRecording::merge(&[tc_c.snapshot()]);
    assert!(matches!(
        verify_and_replay_offline(&only_client, offline_order_oracle),
        ReplayVerdict::Inconclusive { .. }
    ));
    // B: deleted HandlerDecision.
    let mut no_dec = good.clone();
    no_dec.events.retain(|e| e.kind != TraceEventKind::HandlerDecision);
    assert!(matches!(
        verify_and_replay_offline(&no_dec, offline_order_oracle),
        ReplayVerdict::Inconclusive { .. }
    ));
    // C: empty OwnershipTransfer.replay_input.
    let mut empty_own = good.clone();
    empty_own.events.push(TraceEvent {
        node_id: 3,
        process_id: 99,
        trace_id: 0xD4,
        span_id: 9999,
        parent_span_id: 0,
        causal_seq: 9999,
        timestamp_ms: now_unix_ms(),
        kind: TraceEventKind::OwnershipTransfer,
        method: "ownership.transfer".into(),
        idempotency_key: None,
        payload_sha256: [0u8; 32],
        result_digest: sha256(&[]),
        replay_input: Vec::new(),
        detail: "empty".into(),
    });
    assert!(matches!(
        verify_and_replay_offline(&empty_own, offline_order_oracle),
        ReplayVerdict::Inconclusive { .. }
    ));
    // D: conflicting parent_span_id for same span_id.
    let mut bad_parent = good.clone();
    let target_span = good.events.iter().find(|e| e.kind == TraceEventKind::ServerRecv).expect("srv").span_id;
    bad_parent.events.push(TraceEvent {
        node_id: 3,
        process_id: std::process::id(),
        trace_id: 0xD4,
        span_id: target_span,
        parent_span_id: 777_777,
        causal_seq: 8888,
        timestamp_ms: now_unix_ms(),
        kind: TraceEventKind::Error,
        method: "worker.apply_order".into(),
        idempotency_key: None,
        payload_sha256: [0u8; 32],
        result_digest: [0u8; 32],
        replay_input: Vec::new(),
        detail: "conflict".into(),
    });
    assert!(matches!(
        verify_and_replay_offline(&bad_parent, offline_order_oracle),
        ReplayVerdict::Inconclusive { .. }
    ));
    // E: conflicting duplicate WalCommit digest for same idempotency_key.
    let mut dup_wal = good.clone();
    let mut evil_wal = good.events.iter().find(|e| e.kind == TraceEventKind::WalCommit).expect("wal").clone();
    evil_wal.causal_seq = 7777;
    evil_wal.result_digest[0] ^= 0xAA;
    dup_wal.events.push(evil_wal);
    assert!(matches!(
        verify_and_replay_offline(&dup_wal, offline_order_oracle),
        ReplayVerdict::Diverged { .. }
    ));
    // F: tampered ClientRecv.result_digest mismatching ServerSend.
    let mut bad_recv = good.clone();
    bad_recv
        .events
        .iter_mut()
        .find(|e| e.kind == TraceEventKind::ClientRecv)
        .expect("recv")
        .result_digest[0] ^= 0x55;
    assert!(matches!(
        verify_and_replay_offline(&bad_recv, offline_order_oracle),
        ReplayVerdict::Diverged { .. }
    ));

    // 3. client_created_ms == 0 MUST hit compaction cutoff (Expired).
    let store = IdempotencyStore::open(dir.join("cutoff"), 1, 16).expect("store");
    let g = match store.begin("old-k", [1u8; 32], 100, 100).expect("begin") {
        slime_net::rpc::DedupLookup::Execute(g) => g,
        _ => panic!("expected Execute"),
    };
    store.commit(g, b"ok".to_vec(), 100).expect("commit");
    assert_eq!(store.compact(200).expect("compact"), 1);
    assert!(matches!(
        store.begin("zero-ts", [2u8; 32], 0, 200).expect("begin zero"),
        slime_net::rpc::DedupLookup::Expired
    ));

    // 4. Failed handler must NOT burn ownership epoch.
    let mut ledger = OwnershipLedger::new();
    let lease = now_unix_ms() + 30_000;
    ledger.mint(88, 2, lease).expect("mint");
    let w3 = build_worker_server(&dir.join("own_rb"), SchemaVersion::new(2, 0), 60_000, TraceCollector::new(3), None, Some(ledger));
    let c3 = RpcV2Client::connect(ProviderEndpoint::Local(w3), ClientConfig::default());
    let tx88 = OwnershipTransfer {
        resource_id: 88,
        epoch: 2,
        from_node: 2,
        to_node: 3,
        lease_expires_ms: lease + 30_000,
        payload: b"p".to_vec(),
    };
    let mut bad_csv = VersionedMessage::new(SchemaVersion::new(2, 0));
    bad_csv.set_string(TAG_CSV, "not-valid-csv");
    assert!(c3
        .call(
            "worker.apply_order",
            FEATURE_OPT_OWNERSHIP,
            IdempotencyClass::IdempotentWrite,
            Some("rb-bad".into()),
            Some(tx88.clone()),
            Deadline::after(now_unix_ms(), 2_000),
            &CancellationToken::new(),
            TraceContext::root(0xD5, 1),
            bad_csv,
        )
        .expect("resp")
        .result
        .is_err());
    let mut good_csv = VersionedMessage::new(SchemaVersion::new(2, 0));
    good_csv.set_string(TAG_CSV, "1,50");
    assert!(c3
        .call(
            "worker.apply_order",
            FEATURE_OPT_OWNERSHIP,
            IdempotencyClass::IdempotentWrite,
            Some("rb-good".into()),
            Some(tx88),
            Deadline::after(now_unix_ms(), 2_000),
            &CancellationToken::new(),
            TraceContext::root(0xD6, 1),
            good_csv,
        )
        .expect("resp")
        .result
        .is_ok());

    // 5. epoch = u64::MAX must reject overflow instead of saturating/repeating.
    let max_snap_tx = OwnershipTransfer {
        resource_id: 99,
        epoch: u64::MAX,
        from_node: 1,
        to_node: 2,
        lease_expires_ms: lease,
        payload: Vec::new(),
    };
    let mut max_bytes = Vec::new();
    max_bytes.extend_from_slice(&1u32.to_be_bytes());
    max_bytes.extend_from_slice(&99u64.to_be_bytes());
    max_bytes.extend_from_slice(&u64::MAX.to_be_bytes());
    max_bytes.extend_from_slice(&1u32.to_be_bytes());
    max_bytes.extend_from_slice(&lease.to_be_bytes());
    let crc = {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for &b in &max_bytes {
            h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3u64);
        }
        ((h >> 32) ^ h) as u32
    };
    let mut sown = b"SOWN".to_vec();
    sown.extend_from_slice(&(max_bytes.len() as u32).to_be_bytes());
    sown.extend_from_slice(&crc.to_be_bytes());
    sown.extend_from_slice(&max_bytes);
    let mut max_ledger = OwnershipLedger::decode(&sown).expect("decode u64::MAX ledger");
    assert!(matches!(
        max_ledger.apply_transfer(&max_snap_tx, now_unix_ms()),
        Err(RpcV2Error::OwnershipFenced { .. })
    ));

    // 6. Client rejects spoofed Ok response with mismatched server_version.major or request_id=0.
    for (spoof_id, spoof_major) in [(1u64, 9u16), (0u64, 2u16)] {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind spoof");
        let addr = listener.local_addr().expect("addr");
        let th = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let (FrameKind::UnaryRequest, body) = read_frame(&mut sock).expect("read").expect("frame") else {
                panic!("expected UnaryRequest");
            };
            let _ = RpcV2Request::decode_body(&body).expect("decode req");
            let resp = RpcV2Response {
                request_id: spoof_id,
                server_version: SchemaVersion::new(spoof_major, 0),
                replayed: false,
                result: Ok(VersionedMessage::new(SchemaVersion::new(spoof_major, 0))),
            };
            write_frame(&mut sock, FrameKind::UnaryResponse, &resp.encode_body()).expect("write");
        });
        let spoof_cli = RpcV2Client::connect(
            ProviderEndpoint::Remote(addr),
            ClientConfig {
                retry_policy: RetryPolicy { max_attempts: 1, base_backoff_ms: 5, max_backoff_ms: 5 },
                io_timeout: Duration::from_millis(500),
                trace: None,
            },
        );
        let err = spoof_cli
            .call(
                "x",
                0,
                IdempotencyClass::IdempotentRead,
                None,
                None,
                Deadline::after(now_unix_ms(), 2_000),
                &CancellationToken::new(),
                TraceContext::root(1, 1),
                VersionedMessage::new(SchemaVersion::new(2, 0)),
            )
            .expect_err("must reject spoofed response");
        assert!(
            matches!(err, RpcV2Error::SchemaIncompatible { .. } | RpcV2Error::Protocol(_)),
            "got {err:?}"
        );
        th.join().expect("join spoof");
    }

    // 7. Duplicate TLV tags rejected on decode.
    let mut dup_tlv = Vec::new();
    dup_tlv.extend_from_slice(&2u16.to_be_bytes());
    dup_tlv.extend_from_slice(&0u16.to_be_bytes());
    dup_tlv.extend_from_slice(&2u32.to_be_bytes());
    for val in [b"legit", b"evil!"] {
        dup_tlv.extend_from_slice(&1u16.to_be_bytes());
        dup_tlv.extend_from_slice(&(val.len() as u32).to_be_bytes());
        dup_tlv.extend_from_slice(val);
    }
    assert!(VersionedMessage::decode(&dup_tlv).is_err());

    let _ = fs::remove_dir_all(&dir);
}
