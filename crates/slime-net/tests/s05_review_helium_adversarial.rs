//! Independent blind-review adversarial tests for S05 multi-cert chains,
//! configurable HTTP/3 deadlines, and shared TCP+UDP admission budgets.
#![cfg(all(feature = "secure-h3", not(target_arch = "wasm32")))]
#![allow(clippy::unwrap_used)]

use bytes::Bytes;
use http::{uri::Authority, Method, Request, Response};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair,
    SanType,
};
use slime_io::NetGrant;
use slime_net::admission::{AdmissionBudget, TransportKind};
use slime_net::rpc::{
    now_unix_ms, CancellationToken, ClientConfig, Deadline, HandlerOutput, IdempotencyClass,
    ProviderEndpoint, RetryPolicy, RpcV2Client, RpcV2Error, RpcV2Server, SchemaVersion,
    TcpRpcServer, TraceContext, VersionedMessage,
};
use slime_net::secure_h3::{
    parse_der_cert_sequence, Client, Limits, Network, Provider, Server, MAX_CERT_CHAIN_LEN,
};
use std::io;
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime};
use tokio::time::Instant;

struct ChainFixture {
    root_der: Vec<u8>,
    wrong_root_der: Vec<u8>,
    inter_der: Vec<u8>,
    leaf_der: Vec<u8>,
    leaf_key_der: Vec<u8>,
    expired_leaf_der: Vec<u8>,
    expired_leaf_key_der: Vec<u8>,
    wrong_host_leaf_der: Vec<u8>,
    wrong_host_leaf_key_der: Vec<u8>,
}

fn ca_params(cn: &str, path_len: u8) -> CertificateParams {
    let mut params = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, cn);
    params.distinguished_name = dn;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(path_len));
    params.not_before = (SystemTime::now() - Duration::from_secs(3600)).into();
    params.not_after = (SystemTime::now() + Duration::from_secs(86400)).into();
    params
}

fn leaf_params(sans: Vec<SanType>, not_before: SystemTime, not_after: SystemTime) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.subject_alt_names = sans;
    params.is_ca = IsCa::NoCa;
    params.not_before = not_before.into();
    params.not_after = not_after.into();
    params
}

fn make_chain() -> ChainFixture {
    let root_key = KeyPair::generate().unwrap();
    let root_params = ca_params("Helium Test Root", 2);
    let root_cert = root_params.self_signed(&root_key).unwrap();
    let root_issuer = Issuer::new(root_params, root_key);

    let wrong_root_key = KeyPair::generate().unwrap();
    let wrong_root_cert = ca_params("Wrong Root", 2).self_signed(&wrong_root_key).unwrap();

    let inter_key = KeyPair::generate().unwrap();
    let inter_params = ca_params("Helium Test Inter", 0);
    let inter_cert = inter_params.signed_by(&inter_key, &root_issuer).unwrap();
    let inter_issuer = Issuer::new(inter_params, inter_key);

    let now = SystemTime::now();
    let leaf_key = KeyPair::generate().unwrap();
    let leaf_cert = leaf_params(
        vec![SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST))],
        now - Duration::from_secs(600),
        now + Duration::from_secs(3600),
    )
    .signed_by(&leaf_key, &inter_issuer)
    .unwrap();

    let expired_key = KeyPair::generate().unwrap();
    let expired_cert = leaf_params(
        vec![SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST))],
        now - Duration::from_secs(7200),
        now - Duration::from_secs(3600),
    )
    .signed_by(&expired_key, &inter_issuer)
    .unwrap();

    let wrong_host_key = KeyPair::generate().unwrap();
    let wrong_host_cert = leaf_params(
        vec![SanType::DnsName("other.example".try_into().unwrap())],
        now - Duration::from_secs(600),
        now + Duration::from_secs(3600),
    )
    .signed_by(&wrong_host_key, &inter_issuer)
    .unwrap();

    ChainFixture {
        root_der: root_cert.der().to_vec(),
        wrong_root_der: wrong_root_cert.der().to_vec(),
        inter_der: inter_cert.der().to_vec(),
        leaf_der: leaf_cert.der().to_vec(),
        leaf_key_der: leaf_key.serialize_der(),
        expired_leaf_der: expired_cert.der().to_vec(),
        expired_leaf_key_der: expired_key.serialize_der(),
        wrong_host_leaf_der: wrong_host_cert.der().to_vec(),
        wrong_host_leaf_key_der: wrong_host_key.serialize_der(),
    }
}

fn concat_der(items: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

fn echo_rpc_server() -> Arc<RpcV2Server> {
    let mut srv = RpcV2Server::new(SchemaVersion::new(1, 0));
    srv.register_unary(
        "echo",
        Arc::new(|_, msg| Ok(HandlerOutput::plain(msg.clone()))),
    );
    Arc::new(srv)
}

#[test]
fn der_sequence_parser_rejects_malformed_and_enforces_bounds() {
    let bad_cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", vec![]),
        ("single tag byte", vec![0x30]),
        ("non-sequence SET tag", vec![0x31, 0x00]),
        ("indefinite length", vec![0x30, 0x80, 0x00, 0x00]),
        ("truncated 1-byte length header", vec![0x30, 0x81]),
        ("truncated 2-byte length header", vec![0x30, 0x82, 0x01]),
        (
            "length octet count > 4",
            vec![0x30, 0x85, 0x01, 0x00, 0x00, 0x00, 0x00],
        ),
        ("leading zero in long length", vec![0x30, 0x82, 0x00, 0x80]),
        ("non-minimal 0x81 length < 0x80", {
            let mut v = vec![0x30, 0x81, 0x7f];
            v.extend(std::iter::repeat_n(0u8, 0x7f));
            v
        }),
        ("non-minimal 0x82 length < 0x100", {
            let mut v = vec![0x30, 0x82, 0x00, 0x80];
            v.extend(std::iter::repeat_n(0u8, 0x80));
            v
        }),
        (
            "u32 max length overflow",
            vec![0x30, 0x84, 0xff, 0xff, 0xff, 0xff],
        ),
        ("truncated body", vec![0x30, 0x05, 0x01, 0x02]),
        ("trailing garbage byte", vec![0x30, 0x02, 0x01, 0x02, 0x00]),
        (
            "trailing non-sequence",
            vec![0x30, 0x02, 0x01, 0x02, 0x31, 0x00],
        ),
        (
            "trailing truncated tag",
            vec![0x30, 0x02, 0x01, 0x02, 0x30],
        ),
    ];
    for (name, bytes) in bad_cases {
        let err = parse_der_cert_sequence(&bytes)
            .expect_err(&format!("expected failure for {name}"));
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "case: {name}");
    }

    // Exactly MAX_CERT_CHAIN_LEN (16) elements succeeds; 17 fails.
    let one = [0x30u8, 0x02, 0xaa, 0xbb];
    let sixteen = one.repeat(MAX_CERT_CHAIN_LEN);
    let parsed = parse_der_cert_sequence(&sixteen).expect("16 elements should succeed");
    assert_eq!(parsed.len(), MAX_CERT_CHAIN_LEN);
    assert!(parsed.iter().all(|c| c.as_slice() == one));

    let seventeen = one.repeat(MAX_CERT_CHAIN_LEN + 1);
    let err = parse_der_cert_sequence(&seventeen).expect_err("17 elements must fail");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn der_sequence_empty_seq_is_rejected_by_client_and_server() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _g = rt.enter();
    let fx = make_chain();

    // Note: parse_der_cert_sequence allows [0x30, 0x00], so Client/Server must still reject it.
    let empty_seq = vec![0x30u8, 0x00];
    let parsed = parse_der_cert_sequence(&empty_seq).unwrap();
    assert_eq!(parsed, vec![empty_seq.clone()]);

    let sock_c = UdpSocket::bind("127.0.0.1:0").unwrap();
    assert!(Client::new(sock_c, &parsed, Limits::default()).is_err());

    let sock_c2 = UdpSocket::bind("127.0.0.1:0").unwrap();
    assert!(Client::new(sock_c2, &[], Limits::default()).is_err());

    let sock_c3 = UdpSocket::bind("127.0.0.1:0").unwrap();
    assert!(Client::new(sock_c3, &[vec![]], Limits::default()).is_err());

    let sock_c4 = UdpSocket::bind("127.0.0.1:0").unwrap();
    let too_many: Vec<Vec<u8>> = std::iter::repeat_n(fx.root_der.clone(), MAX_CERT_CHAIN_LEN + 1)
        .collect();
    assert!(Client::new(sock_c4, &too_many, Limits::default()).is_err());

    let sock_s = UdpSocket::bind("127.0.0.1:0").unwrap();
    assert!(Server::new(sock_s, &parsed, fx.leaf_key_der.clone(), Limits::default()).is_err());

    let sock_s2 = UdpSocket::bind("127.0.0.1:0").unwrap();
    assert!(Server::new(sock_s2, &[], fx.leaf_key_der.clone(), Limits::default()).is_err());

    let sock_s3 = UdpSocket::bind("127.0.0.1:0").unwrap();
    assert!(Server::new(sock_s3, &too_many, fx.leaf_key_der.clone(), Limits::default()).is_err());
}

#[test]
fn grant_check_runs_before_malformed_der_in_listen_and_connect() {
    let mut denied = Provider::new(NetGrant::denied(), Duration::from_secs(2)).unwrap();
    let bad_der = vec![0x30, 0x80, 0x00, 0x00];

    let err_listen = denied
        .listen("127.0.0.1:0", bad_der.clone(), vec![1, 2, 3])
        .expect_err("denied listen must fail");
    assert_eq!(err_listen.kind(), io::ErrorKind::PermissionDenied);

    let err_connect = denied
        .connect("127.0.0.1:443", bad_der)
        .expect_err("denied connect must fail");
    assert_eq!(err_connect.kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn provider_multicert_chain_roundtrip_and_failure_modes() {
    let fx = make_chain();
    let limits = Duration::from_secs(3);

    // 1. Valid concatenated DER chain + multiple concatenated trust anchors.
    let mut server = Provider::new(NetGrant::loopback(4), limits).unwrap();
    let mut client = Provider::new(NetGrant::loopback(4), limits).unwrap();
    let full_chain = concat_der(&[&fx.leaf_der, &fx.inter_der]);
    let anchors = concat_der(&[&fx.wrong_root_der, &fx.root_der]);

    let listener = server
        .listen("127.0.0.1:0", full_chain.clone(), fx.leaf_key_der.clone())
        .expect("listen with concatenated chain");
    let addr = server.address(listener).unwrap();

    let mut srv_bg = server.clone();
    let srv_thread = thread::spawn(move || -> io::Result<()> {
        let conn = srv_bg.accept(listener)?;
        let ex = srv_bg.receive(conn)?;
        let mut body = Vec::new();
        while let Some(chunk) = srv_bg.read(ex)? {
            body.extend_from_slice(&chunk);
        }
        srv_bg.respond(ex, 200, b"content-length\x005\x00")?;
        srv_bg.write(ex, b"hello".to_vec())?;
        srv_bg.finish(ex, b"")?;
        assert_eq!(body, b"ping");
        srv_bg.close(ex)?;
        let _ = srv_bg.receive(conn);
        srv_bg.close(conn)?;
        srv_bg.close(listener)?;
        Ok(())
    });

    let conn = client.connect(&addr, anchors.clone()).expect("connect with root anchor bundle");
    let ex = client.open(conn, "POST", "/check", b"content-length\x004\x00").unwrap();
    client.write(ex, b"ping".to_vec()).unwrap();
    client.finish(ex, b"").unwrap();
    client.response(ex).unwrap();
    let head = String::from_utf8(client.head(ex).unwrap()).unwrap();
    assert!(head.starts_with("200\0"), "head={head:?}");
    let mut reply = Vec::new();
    while let Some(chunk) = client.read(ex).unwrap() {
        reply.extend_from_slice(&chunk);
    }
    assert_eq!(reply, b"hello");
    client.close(ex).unwrap();
    client.close(conn).unwrap();
    srv_thread.join().unwrap().unwrap();

    // 2. Explicit listen_chain + connect_anchors with 17 anchors/certs rejected.
    assert_eq!(
        server
            .listen_chain("127.0.0.1:0", vec![], fx.leaf_key_der.clone())
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    let seventeen_certs = vec![fx.root_der.clone(); MAX_CERT_CHAIN_LEN + 1];
    assert_eq!(
        client
            .connect_anchors(&addr, seventeen_certs)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );

    // Helper for TLS handshake failure cases (missing intermediate, wrong CA, wrong host, expired leaf).
    let expect_connect_fail = |name: &str, chain: Vec<Vec<u8>>, key: Vec<u8>, trust: Vec<Vec<u8>>| {
        let mut s = Provider::new(NetGrant::loopback(2), Duration::from_secs(2)).unwrap();
        let mut c = Provider::new(NetGrant::loopback(2), Duration::from_secs(2)).unwrap();
        let l = s.listen_chain("127.0.0.1:0", chain, key).unwrap();
        let a = s.address(l).unwrap();
        let mut s_bg = s.clone();
        let st = thread::spawn(move || {
            let _ = s_bg.accept(l);
            let _ = s_bg.close(l);
        });
        let res = c.connect_anchors(&a, trust);
        assert!(res.is_err(), "{name} unexpectedly succeeded");
        st.join().unwrap();
    };

    expect_connect_fail(
        "missing intermediate",
        vec![fx.leaf_der.clone()],
        fx.leaf_key_der.clone(),
        vec![fx.root_der.clone()],
    );
    expect_connect_fail(
        "wrong root CA",
        vec![fx.leaf_der.clone(), fx.inter_der.clone()],
        fx.leaf_key_der.clone(),
        vec![fx.wrong_root_der.clone()],
    );
    expect_connect_fail(
        "wrong hostname",
        vec![fx.wrong_host_leaf_der.clone(), fx.inter_der.clone()],
        fx.wrong_host_leaf_key_der.clone(),
        vec![fx.root_der.clone()],
    );
    expect_connect_fail(
        "expired leaf",
        vec![fx.expired_leaf_der.clone(), fx.inter_der.clone()],
        fx.expired_leaf_key_der.clone(),
        vec![fx.root_der.clone()],
    );
}

#[test]
fn admission_budget_zero_panic_unwind_and_concurrent_saturation() {
    // Zero budget fails closed.
    let zero = AdmissionBudget::new(0, 0);
    assert_eq!(
        zero.try_reserve_connection(TransportKind::Tcp).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(
        zero.try_reserve_connection(TransportKind::Udp).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(zero.try_reserve_worker().err().unwrap().kind(), io::ErrorKind::WouldBlock);

    // Panic unwinding releases both connection and worker leases without underflow.
    let budget = AdmissionBudget::new(2, 1);
    let b_clone = budget.clone();
    let res = catch_unwind(AssertUnwindSafe(move || {
        let _c = b_clone.try_reserve_connection(TransportKind::Udp).unwrap();
        let _w = b_clone.try_reserve_worker().unwrap();
        let snap = b_clone.snapshot();
        assert_eq!((snap.connections, snap.udp, snap.workers), (1, 1, 1));
        panic!("simulated unwind");
    }));
    assert!(res.is_err());
    let snap = budget.snapshot();
    assert_eq!(
        (snap.connections, snap.tcp, snap.udp, snap.workers),
        (0, 0, 0, 0)
    );

    // Concurrent multi-threaded saturation across TCP, UDP, and workers.
    let shared = AdmissionBudget::new(4, 2);
    let peak_conn = Arc::new(AtomicUsize::new(0));
    let peak_work = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for tid in 0..8usize {
        let b = shared.clone();
        let pc = Arc::clone(&peak_conn);
        let pw = Arc::clone(&peak_work);
        handles.push(thread::spawn(move || {
            for iter in 0..300usize {
                let kind = if (tid + iter) % 2 == 0 {
                    TransportKind::Tcp
                } else {
                    TransportKind::Udp
                };
                if let Ok(conn) = b.try_reserve_connection(kind) {
                    let s = b.snapshot();
                    assert!(s.connections <= 4, "connections overflow: {s:?}");
                    pc.fetch_max(s.connections, Ordering::Relaxed);
                    if let Ok(worker) = b.try_reserve_worker() {
                        let sw = b.snapshot();
                        assert!(sw.workers <= 2, "workers overflow: {sw:?}");
                        pw.fetch_max(sw.workers, Ordering::Relaxed);
                        thread::yield_now();
                        drop(worker);
                    }
                    drop(conn);
                }
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert!(peak_conn.load(Ordering::Relaxed) >= 1);
    assert!(peak_work.load(Ordering::Relaxed) >= 1);
    let final_snap = shared.snapshot();
    assert_eq!(
        (final_snap.connections, final_snap.tcp, final_snap.udp, final_snap.workers),
        (0, 0, 0, 0)
    );
}

#[test]
fn narrow_grant_is_not_widened_and_shared_tcp_udp_budget_enforces_cap() {
    let fx = make_chain();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let _g = rt.enter();

    // Narrow grant (1) combined with large shared budget (10) still caps UDP at 1.
    let large = AdmissionBudget::new(10, 10);
    let net_narrow = Network::with_budget(NetGrant::loopback(1), Limits::default(), large.clone());
    let l1 = net_narrow
        .listen(
            "127.0.0.1:0".parse().unwrap(),
            &[fx.leaf_der.clone(), fx.inter_der.clone()],
            fx.leaf_key_der.clone(),
        )
        .unwrap();
    let err = net_narrow
        .listen(
            "127.0.0.1:0".parse().unwrap(),
            &[fx.leaf_der.clone(), fx.inter_der.clone()],
            fx.leaf_key_der.clone(),
        )
        .err()
        .expect("narrow grant must refuse second UDP listener");
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    assert_eq!(large.snapshot().udp, 1);

    // TCP can still reserve a remaining slot from the larger shared budget.
    let tcp_lease = large.try_reserve_connection(TransportKind::Tcp).unwrap();
    assert_eq!((large.snapshot().connections, large.snapshot().tcp, large.snapshot().udp), (2, 1, 1));
    drop(tcp_lease);
    drop(l1);
    assert_eq!(large.snapshot().connections, 0);

    // Shared budget of 1: TcpRpcServer holds listener slot; UDP listen fails; drop frees slot.
    let tiny = AdmissionBudget::new(1, 1);
    let tcp_srv = TcpRpcServer::bind_with_budget(
        "127.0.0.1:0".parse().unwrap(),
        echo_rpc_server(),
        tiny.clone(),
    )
    .unwrap();
    let busy_addr = tcp_srv.local_addr();
    assert_eq!((tiny.snapshot().connections, tiny.snapshot().tcp), (1, 1));

    let net_tiny = Network::with_budget(NetGrant::loopback(8), Limits::default(), tiny.clone());
    let err = net_tiny
        .listen(
            "127.0.0.1:0".parse().unwrap(),
            &[fx.leaf_der.clone(), fx.inter_der.clone()],
            fx.leaf_key_der.clone(),
        )
        .err()
        .expect("shared budget=1 must refuse UDP listener");
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);

    // Bind failure on occupied port must release listener lease cleanly.
    let bind_budget = AdmissionBudget::new(2, 2);
    assert!(TcpRpcServer::bind_with_budget(busy_addr, echo_rpc_server(), bind_budget.clone()).is_err());
    assert_eq!(bind_budget.snapshot().connections, 0);

    drop(tcp_srv);
    assert_eq!((tiny.snapshot().connections, tiny.snapshot().tcp), (0, 0));

    // max_workers = 0: accepted TCP connection fails worker reservation and MUST NOT leak conn slot.
    let no_workers = AdmissionBudget::new(4, 0);
    let srv_nw = TcpRpcServer::bind_with_budget(
        "127.0.0.1:0".parse().unwrap(),
        echo_rpc_server(),
        no_workers.clone(),
    )
    .unwrap();
    let nw_addr = srv_nw.local_addr();
    let _probe = TcpStream::connect(nw_addr).unwrap();
    thread::sleep(Duration::from_millis(80));
    let snap_nw = no_workers.snapshot();
    assert_eq!(snap_nw.connections, 1, "accepted conn leaked without worker: {snap_nw:?}");
    assert_eq!(snap_nw.workers, 0);
    drop(srv_nw);
    assert_eq!(no_workers.snapshot().connections, 0);

    // Shared budget=2 filled by 1 TCP listener + 1 UDP listener rejects RpcV2Client::with_budget dial.
    let two = AdmissionBudget::new(2, 2);
    let srv2 = TcpRpcServer::bind_with_budget(
        "127.0.0.1:0".parse().unwrap(),
        echo_rpc_server(),
        two.clone(),
    )
    .unwrap();
    let net2 = Network::with_budget(NetGrant::loopback(4), Limits::default(), two.clone());
    let l2 = net2
        .listen(
            "127.0.0.1:0".parse().unwrap(),
            &[fx.leaf_der, fx.inter_der],
            fx.leaf_key_der,
        )
        .unwrap();
    assert_eq!((two.snapshot().connections, two.snapshot().tcp, two.snapshot().udp), (2, 1, 1));
    let client = RpcV2Client::connect(
        ProviderEndpoint::Remote(srv2.local_addr()),
        ClientConfig {
            retry_policy: RetryPolicy {
                max_attempts: 1,
                ..RetryPolicy::default()
            },
            ..ClientConfig::default()
        },
    )
    .with_budget(two.clone());
    let msg = VersionedMessage::new(SchemaVersion::new(1, 0));
    let call_err = client
        .call(
            "echo",
            0,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 2000),
            &CancellationToken::new(),
            TraceContext::root(1, 1),
            msg,
        )
        .unwrap_err();
    assert!(
        matches!(
            call_err,
            RpcV2Error::RetryExhausted { attempts: 1, ref last_error }
                if matches!(last_error.as_ref(), RpcV2Error::Overloaded)
        ),
        "got {call_err:?}"
    );
    drop(l2);
    drop(srv2);
    assert_eq!((two.snapshot().connections, two.snapshot().tcp, two.snapshot().udp), (0, 0, 0));

    // Also verify occupied-listener check variable is dropped cleanly via TcpListener usage.
    let _ = TcpListener::bind("127.0.0.1:0").unwrap();
}

#[test]
fn deadlines_reject_invalid_values_and_expire_cleanly() {
    let invalid_durations = [
        Duration::ZERO,
        Duration::from_nanos(999_999),
        Duration::MAX,
        Duration::from_millis(1u64 << 62),
    ];
    for d in invalid_durations {
        assert_eq!(
            Limits::new(d, 1024, 1024).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "Limits::new should reject {d:?}"
        );
    }

    let fx = make_chain();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let limits = Limits::new(Duration::from_secs(3), 4096, 4096).unwrap();
        let sock_s = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = sock_s.local_addr().unwrap();
        let chain = vec![fx.leaf_der.clone(), fx.inter_der.clone()];
        let server = Server::new(sock_s, &chain, fx.leaf_key_der.clone(), limits).unwrap();
        let accept_task = tokio::spawn(async move { server.accept().await.unwrap() });

        let sock_c = UdpSocket::bind("127.0.0.1:0").unwrap();
        let client = Client::new(sock_c, std::slice::from_ref(&fx.root_der), limits).unwrap();
        let authority: Authority = addr.to_string().parse().unwrap();
        let mut c_sess = client.connect(addr, authority.clone()).await.unwrap();
        let mut s_sess = accept_task.await.unwrap();

        // Already-expired deadline returns TimedOut immediately without hanging.
        let past = Instant::now() - Duration::from_secs(1);
        let req_empty = Request::builder()
            .method(Method::GET)
            .uri(format!("https://{authority}/slow"))
            .body(())
            .unwrap();
        let start = Instant::now();
        let err = c_sess
            .open_with_deadline(req_empty, past)
            .await
            .err()
            .expect("expired open_with_deadline must fail");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_millis(500));

        let req_bytes = Request::builder()
            .method(Method::GET)
            .uri(format!("https://{authority}/slow"))
            .body(Bytes::new())
            .unwrap();
        let err = c_sess.request_with_deadline(req_bytes, past).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);

        let err = s_sess
            .open_with_deadline(past)
            .await
            .err()
            .expect("expired server open_with_deadline must fail");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);

        // Short real deadline on idle peer times out promptly.
        let start = Instant::now();
        let err = s_sess
            .open_with_deadline(Instant::now() + Duration::from_millis(120))
            .await
            .err()
            .expect("short server deadline must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));

        // Client request against silent server times out promptly.
        let req_wait = Request::builder()
            .method(Method::GET)
            .uri(format!("https://{authority}/silent"))
            .body(Bytes::new())
            .unwrap();
        let start = Instant::now();
        let err = c_sess
            .request_with_deadline(req_wait, Instant::now() + Duration::from_millis(120))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));

        // Keep Response import used cleanly.
        let _ = Response::builder();
    });

    // Provider::open_with_deadline & receive_with_deadline reject invalid timeouts.
    let mut prov = Provider::new(NetGrant::loopback(2), Duration::from_secs(2)).unwrap();
    for d in invalid_durations {
        assert_eq!(
            prov.open_with_deadline(999, "GET", "/", b"", d).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            prov.receive_with_deadline(999, d).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    // Provider::receive_with_deadline times out promptly on silent connected peer.
    let mut srv_p = Provider::new(NetGrant::loopback(2), Duration::from_secs(5)).unwrap();
    let mut cli_p = Provider::new(NetGrant::loopback(2), Duration::from_secs(5)).unwrap();
    let l = srv_p
        .listen_chain("127.0.0.1:0", vec![fx.leaf_der, fx.inter_der], fx.leaf_key_der)
        .unwrap();
    let a = srv_p.address(l).unwrap();
    let mut s_bg = srv_p.clone();
    let st = thread::spawn(move || {
        let conn = s_bg.accept(l).unwrap();
        let t0 = Instant::now();
        let err = s_bg
            .receive_with_deadline(conn, Duration::from_millis(120))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(t0.elapsed() < Duration::from_secs(2));
        s_bg.close(conn).unwrap();
        s_bg.close(l).unwrap();
    });
    let conn = cli_p.connect_anchors(&a, vec![fx.root_der]).unwrap();
    st.join().unwrap();
    cli_p.close(conn).unwrap();
}
