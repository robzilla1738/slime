//! Proof-first tests for S05 HTTP/3 gaps:
//! - multi-certificate chains and multiple DER trust anchors (plus fail-closed negatives)
//! - explicit configurable stream deadlines (plus zero/overflow/expired rejections)
//! - shared TCP+UDP connection admission and worker accounting across `slime-net` transports
#![cfg(all(feature = "secure-h3", not(target_arch = "wasm32")))]

use bytes::Bytes;
use http::{Request, Response};
use rcgen::{
    date_time_ymd, BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, SanType,
};
use slime_io::NetGrant;
use slime_net::admission::{AdmissionBudget, TransportKind};
use slime_net::rpc::{
    now_unix_ms, CancellationToken, ClientConfig, Deadline, HandlerOutput, IdempotencyClass,
    ProviderEndpoint, RpcV2Client, RpcV2Error, RpcV2Server, SchemaVersion, TcpRpcServer,
    TraceContext, VersionedMessage,
};
use slime_net::secure_h3::{
    parse_der_cert_sequence, Client, Limits, Network, Provider, Server, MAX_CERT_CHAIN_LEN,
};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant as StdInstant};
use tokio::time::Instant;

struct ChainFixture {
    root_der: Vec<u8>,
    unrelated_root_der: Vec<u8>,
    intermediate_der: Vec<u8>,
    leaf_der: Vec<u8>,
    leaf_key_der: Vec<u8>,
    expired_leaf_der: Vec<u8>,
    expired_leaf_key_der: Vec<u8>,
    future_leaf_der: Vec<u8>,
    future_leaf_key_der: Vec<u8>,
}

fn ca_params(cn: &str, path_len: Option<u8>) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(rcgen::DnType::CommonName, cn);
    params.is_ca = IsCa::Ca(match path_len {
        Some(n) => BasicConstraints::Constrained(n),
        None => BasicConstraints::Unconstrained,
    });
    params.not_before = date_time_ymd(2024, 1, 1);
    params.not_after = date_time_ymd(2035, 1, 1);
    params
}

fn leaf_params(not_before: (i32, u8, u8), not_after: (i32, u8, u8)) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.subject_alt_names = vec![
        SanType::DnsName("localhost".try_into().expect("dns name")),
        SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)),
    ];
    params.is_ca = IsCa::NoCa;
    params.not_before = date_time_ymd(not_before.0, not_before.1, not_before.2);
    params.not_after = date_time_ymd(not_after.0, not_after.1, not_after.2);
    params
}

fn build_chain_fixture() -> ChainFixture {
    let root_key = KeyPair::generate().expect("root key");
    let root_params = ca_params("Slime Test Root CA", None);
    let root_cert = root_params.self_signed(&root_key).expect("root cert");
    let root_issuer = Issuer::new(root_params, root_key);

    let unrelated_key = KeyPair::generate().expect("unrelated key");
    let unrelated_cert = ca_params("Slime Unrelated Root CA", None)
        .self_signed(&unrelated_key)
        .expect("unrelated cert");

    let inter_key = KeyPair::generate().expect("inter key");
    let inter_params = ca_params("Slime Test Intermediate CA", Some(0));
    let inter_cert = inter_params
        .signed_by(&inter_key, &root_issuer)
        .expect("inter cert");
    let inter_issuer = Issuer::new(inter_params, inter_key);

    let leaf_key = KeyPair::generate().expect("leaf key");
    let leaf_cert = leaf_params((2024, 1, 1), (2035, 1, 1))
        .signed_by(&leaf_key, &inter_issuer)
        .expect("leaf cert");

    let expired_key = KeyPair::generate().expect("expired key");
    let expired_cert = leaf_params((2020, 1, 1), (2020, 2, 1))
        .signed_by(&expired_key, &inter_issuer)
        .expect("expired cert");

    let future_key = KeyPair::generate().expect("future key");
    let future_cert = leaf_params((2099, 1, 1), (2099, 2, 1))
        .signed_by(&future_key, &inter_issuer)
        .expect("future cert");

    ChainFixture {
        root_der: root_cert.der().to_vec(),
        unrelated_root_der: unrelated_cert.der().to_vec(),
        intermediate_der: inter_cert.der().to_vec(),
        leaf_der: leaf_cert.der().to_vec(),
        leaf_key_der: leaf_key.serialize_der(),
        expired_leaf_der: expired_cert.der().to_vec(),
        expired_leaf_key_der: expired_key.serialize_der(),
        future_leaf_der: future_cert.der().to_vec(),
        future_leaf_key_der: future_key.serialize_der(),
    }
}

fn concat_der(items: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

fn udp_loopback() -> UdpSocket {
    UdpSocket::bind("127.0.0.1:0").expect("bind loopback udp")
}

#[test]
fn der_cert_sequence_parses_chains_and_rejects_malformed() {
    let fx = build_chain_fixture();
    let single = parse_der_cert_sequence(&fx.root_der).expect("single DER cert");
    assert_eq!(single, vec![fx.root_der.clone()]);

    let chain_bytes = concat_der(&[&fx.leaf_der, &fx.intermediate_der]);
    let parsed = parse_der_cert_sequence(&chain_bytes).expect("concatenated DER chain");
    assert_eq!(parsed, vec![fx.leaf_der.clone(), fx.intermediate_der.clone()]);

    // Empty, non-SEQUENCE, indefinite length, non-minimal length, leading-zero length,
    // truncated body, trailing garbage, and > MAX_CERT_CHAIN_LEN must all fail closed.
    let mut trailing = fx.root_der.clone();
    trailing.push(0x00);
    let truncated = &fx.root_der[..fx.root_der.len() - 1];
    let mut too_many = Vec::new();
    for _ in 0..=MAX_CERT_CHAIN_LEN {
        too_many.extend_from_slice(&[0x30, 0x00]);
    }
    for bad in [
        &[][..],
        &[0x31, 0x00],
        &[0x30, 0x80, 0x00, 0x00],
        &[0x30, 0x81, 0x01, 0x00],
        &[0x30, 0x82, 0x00, 0x80],
        truncated,
        &trailing,
        &too_many,
    ] {
        assert!(parse_der_cert_sequence(bad).is_err(), "expected failure for len={}", bad.len());
    }
}

#[tokio::test]
async fn multi_cert_chain_and_multiple_trust_anchors_succeed_and_fail_closed() {
    let fx = build_chain_fixture();
    let limits = Limits::new(Duration::from_secs(3), 16 * 1024, 64 * 1024).expect("limits");
    let full_chain = [fx.leaf_der.clone(), fx.intermediate_der.clone()];

    // Passing control: leaf + intermediate trusted by root, and also with [unrelated, root].
    for anchors in [
        vec![fx.root_der.clone()],
        vec![fx.unrelated_root_der.clone(), fx.root_der.clone()],
    ] {
        let sock = udp_loopback();
        let addr = sock.local_addr().expect("addr");
        let server = Server::new(sock, &full_chain, fx.leaf_key_der.clone(), limits).expect("srv");
        let client = Client::new(udp_loopback(), &anchors, limits).expect("cli");
        let (srv_res, cli_res) = tokio::join!(
            server.accept(),
            client.connect(addr, "localhost".parse().expect("auth"))
        );
        let mut peer = srv_res.expect("server accept");
        let mut session = cli_res.expect("client connect");
        let serve = async {
            let (req, reply) = peer.request().await.expect("recv").expect("req");
            reply.send(Response::new(req.into_body().bytes)).await.expect("send");
        };
        let call = async {
            let resp = session
                .request(Request::post("https://localhost/ok").body(Bytes::from_static(b"chain")).expect("req"))
                .await
                .expect("resp");
            assert_eq!(resp.body().bytes.as_ref(), b"chain");
        };
        tokio::join!(serve, call);
    }

    // Fail-closed negatives: broken chain, wrong hostname, untrusted issuer, expired, future.
    let neg_cases = [
        ("broken_chain", vec![fx.leaf_der.clone()], fx.leaf_key_der.clone(), vec![fx.root_der.clone()], "localhost"),
        ("wrong_host", full_chain.to_vec(), fx.leaf_key_der.clone(), vec![fx.root_der.clone()], "wrong.invalid"),
        ("untrusted_ca", full_chain.to_vec(), fx.leaf_key_der.clone(), vec![fx.unrelated_root_der.clone()], "localhost"),
        ("expired_leaf", vec![fx.expired_leaf_der.clone(), fx.intermediate_der.clone()], fx.expired_leaf_key_der.clone(), vec![fx.root_der.clone()], "localhost"),
        ("future_leaf", vec![fx.future_leaf_der.clone(), fx.intermediate_der.clone()], fx.future_leaf_key_der.clone(), vec![fx.root_der.clone()], "localhost"),
    ];
    for (label, chain, key, anchors, host) in neg_cases {
        let sock = udp_loopback();
        let addr = sock.local_addr().expect("addr");
        let server = Server::new(sock, &chain, key, limits).expect("srv");
        let client = Client::new(udp_loopback(), &anchors, limits).expect("cli");
        let (srv_res, cli_res) = tokio::join!(
            server.accept(),
            client.connect(addr, host.parse().expect("auth"))
        );
        assert!(cli_res.is_err(), "{label}: client MUST reject invalid peer certificate");
        assert!(srv_res.is_err(), "{label}: server MUST NOT complete invalid handshake");
    }

    // Malformed / empty anchor entry inside multi-anchor slice MUST fail closed.
    assert!(Client::new(udp_loopback(), &[fx.root_der.clone(), Vec::new()], limits).is_err());
}

#[test]
fn provider_multi_cert_chain_and_multiple_trust_anchors() {
    let fx = build_chain_fixture();
    let full_chain = [fx.leaf_der.clone(), fx.intermediate_der.clone()];

    // Provider concatenated-DER API and explicit chain/anchor APIs.
    let mut server = Provider::new(NetGrant::loopback(8), Duration::from_secs(5)).expect("provider");
    let chain_concat = concat_der(&[&fx.leaf_der, &fx.intermediate_der]);
    let listener = server
        .listen("127.0.0.1:0", chain_concat, fx.leaf_key_der.clone())
        .expect("listen concatenated chain");
    let addr = server.address(listener).expect("addr");
    let anchors_concat = concat_der(&[&fx.unrelated_root_der, &fx.root_der]);
    let peer_addr = addr.clone();
    let srv_thread = std::thread::spawn(move || -> io::Result<()> {
        let sconn = server.accept(listener)?;
        let req = server.receive(sconn)?;
        server.respond(req, 200, b"")?;
        server.finish(req, b"")?;
        server.close(req)?;
        let _ = server.receive(sconn);
        Ok(())
    });
    let mut client = Provider::new(NetGrant::loopback(8), Duration::from_secs(5)).expect("cli provider");
    let cconn = client.connect(&peer_addr, anchors_concat).expect("connect multi anchor");
    let creq = client.open(cconn, "GET", "/chain", b"").expect("open");
    client.finish(creq, b"").expect("finish");
    client.response(creq).expect("response");
    assert_eq!(client.head(creq).expect("head"), b"200\0");
    client.close(creq).expect("close req");
    client.close(cconn).expect("close conn");
    srv_thread.join().expect("srv join").expect("srv ok");

    // Provider explicit listen_chain + connect_anchors.
    let mut server = Provider::new(NetGrant::loopback(8), Duration::from_secs(5)).expect("provider2");
    let listener = server
        .listen_chain("127.0.0.1:0", full_chain.to_vec(), fx.leaf_key_der.clone())
        .expect("listen_chain");
    let addr = server.address(listener).expect("addr");
    let peer_addr = addr.clone();
    let srv_thread = std::thread::spawn(move || -> io::Result<()> {
        let sconn = server.accept(listener)?;
        let req = server.receive(sconn)?;
        server.respond(req, 204, b"")?;
        server.finish(req, b"")?;
        server.close(req)?;
        let _ = server.receive(sconn);
        Ok(())
    });
    let mut client = Provider::new(NetGrant::loopback(8), Duration::from_secs(5)).expect("cli provider2");
    let cconn = client
        .connect_anchors(&peer_addr, vec![fx.unrelated_root_der.clone(), fx.root_der.clone()])
        .expect("connect_anchors");
    let creq = client.open(cconn, "GET", "/explicit", b"").expect("open");
    client.finish(creq, b"").expect("finish");
    client.response(creq).expect("response");
    assert_eq!(client.head(creq).expect("head"), b"204\0");
    client.close(creq).expect("close req");
    client.close(cconn).expect("close conn");
    srv_thread.join().expect("srv join").expect("srv ok");

    // Ungranted connect with empty/garbage DER MUST return PermissionDenied before DER parsing.
    let mut denied = Provider::new(NetGrant::denied(), Duration::from_secs(2)).expect("denied");
    assert_eq!(
        denied
            .connect("127.0.0.1:443", vec![0xde, 0xad, 0xbe, 0xef])
            .expect_err("denied")
            .kind(),
        ErrorKind::PermissionDenied
    );
}

#[tokio::test]
async fn explicit_stream_deadlines_override_default_and_fail_closed() {
    let identity = rcgen::generate_simple_self_signed(vec!["localhost".into()]).expect("cert");
    let certs = [identity.cert.der().to_vec()];
    let limits = Limits::default();
    let sock = udp_loopback();
    let addr = sock.local_addr().expect("addr");
    let server = Server::new(sock, &certs, identity.signing_key.serialize_der(), limits).expect("srv");
    let client = Client::new(udp_loopback(), &certs, limits).expect("cli");
    let (accept, connect) = tokio::join!(
        server.accept(),
        client.connect(addr, "localhost".parse().expect("auth"))
    );
    let mut peer = accept.expect("peer");
    let mut session = connect.expect("session");

    // Already-expired Instant MUST fail immediately with TimedOut.
    let req = Request::get("https://localhost/expired").body(()).expect("req");
    let err = session
        .open_with_deadline(req, Instant::now())
        .await
        .err()
        .expect("expired must fail");
    assert_eq!(err.kind(), ErrorKind::TimedOut);

    // Short 200ms per-stream deadline on a 30s connection MUST fire promptly.
    let started = StdInstant::now();
    let req = Request::get("https://localhost/slow").body(()).expect("req");
    let (_, pending) = session
        .open_with_deadline(req, Instant::now() + Duration::from_millis(200))
        .await
        .expect("open");
    let err = pending.receive().await.err().expect("must timeout");
    assert_eq!(err.kind(), ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(3));

    // ServerSession::open_with_deadline also rejects expired and short deadlines.
    assert_eq!(
        peer.open_with_deadline(Instant::now())
            .await
            .err()
            .expect("expired server open")
            .kind(),
        ErrorKind::TimedOut
    );
}

#[test]
fn provider_explicit_stream_deadlines_override_default_and_fail_closed() {
    // Provider per-stream deadline API: zero/overflow fail closed; short timeout fires promptly.
    let id2 = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).expect("cert2");
    let cert2 = id2.cert.der().to_vec();
    let mut p_srv = Provider::new(NetGrant::loopback(8), Duration::from_secs(30)).expect("p_srv");
    let listener = p_srv
        .listen("127.0.0.1:0", cert2.clone(), id2.signing_key.serialize_der())
        .expect("listen");
    let p_addr = p_srv.address(listener).expect("addr");
    let mut p_cli = Provider::new(NetGrant::loopback(8), Duration::from_secs(30)).expect("p_cli");
    let mut p_srv_accept = p_srv.clone();
    let accept_t = std::thread::spawn(move || p_srv_accept.accept(listener));
    let cconn = p_cli.connect(&p_addr, cert2).expect("connect");
    let sconn = accept_t.join().expect("accept join").expect("accept ok");

    for bad in [Duration::ZERO, Duration::MAX] {
        assert_eq!(
            p_cli
                .open_with_deadline(cconn, "GET", "/bad", b"", bad)
                .expect_err("bad deadline")
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            p_srv
                .receive_with_deadline(sconn, bad)
                .expect_err("bad receive deadline")
                .kind(),
            ErrorKind::InvalidInput
        );
    }

    let t0 = StdInstant::now();
    assert_eq!(
        p_srv
            .receive_with_deadline(sconn, Duration::from_millis(200))
            .expect_err("receive timeout")
            .kind(),
        ErrorKind::TimedOut
    );
    assert!(t0.elapsed() < Duration::from_secs(3));

    // Passing control: valid explicit deadlines succeed end-to-end.
    let mut p_srv_rx = p_srv.clone();
    let rx_t = std::thread::spawn(move || -> io::Result<()> {
        let req = p_srv_rx.receive_with_deadline(sconn, Duration::from_secs(5))?;
        p_srv_rx.respond(req, 200, b"")?;
        p_srv_rx.finish(req, b"")?;
        p_srv_rx.close(req)?;
        let _ = p_srv_rx.receive_with_deadline(sconn, Duration::from_millis(200));
        Ok(())
    });
    let creq = p_cli
        .open_with_deadline(cconn, "GET", "/ok", b"", Duration::from_secs(5))
        .expect("open ok");
    p_cli.finish(creq, b"").expect("finish");
    p_cli.response(creq).expect("response");
    assert_eq!(p_cli.head(creq).expect("head"), b"200\0");
    p_cli.close(creq).expect("close req");
    p_cli.close(cconn).expect("close conn");
    rx_t.join().expect("rx join").expect("rx ok");
}

#[test]
fn shared_tcp_and_udp_admission_and_worker_budget() {
    let fx = build_chain_fixture();
    let budget = AdmissionBudget::new(4, 2);
    let net = Network::with_budget(
        NetGrant::loopback(4),
        Limits::new(Duration::from_secs(3), 4096, 4096).expect("limits"),
        budget.clone(),
    );

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let _guard = rt.enter();

    // 1 UDP slot consumed by HTTP/3 listener.
    let h3_listener_1 = net
        .listen(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            &[fx.leaf_der.clone(), fx.intermediate_der.clone()],
            fx.leaf_key_der.clone(),
        )
        .expect("h3 listener 1");
    let snap = budget.snapshot();
    assert_eq!((snap.connections, snap.udp, snap.tcp), (1, 1, 0));

    // 1 TCP slot consumed by TcpRpcServer sharing the same AdmissionBudget.
    let mut rpc_server = RpcV2Server::new(SchemaVersion::new(1, 0));
    rpc_server.register_unary(
        "echo",
        Arc::new(|_, msg| Ok(HandlerOutput::plain(msg.clone()))),
    );
    let mut tcp_server = TcpRpcServer::bind_with_budget(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        Arc::new(rpc_server),
        budget.clone(),
    )
    .expect("tcp server");
    let tcp_addr = tcp_server.local_addr();
    let snap = budget.snapshot();
    assert_eq!((snap.connections, snap.udp, snap.tcp), (2, 1, 1));

    // Last 2 slots consumed by two more UDP listeners -> budget now saturated at 4/4.
    let h3_listener_2 = net
        .listen(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            &[fx.leaf_der.clone(), fx.intermediate_der.clone()],
            fx.leaf_key_der.clone(),
        )
        .expect("h3 listener 2");
    let h3_listener_3 = net
        .listen(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            &[fx.leaf_der.clone(), fx.intermediate_der.clone()],
            fx.leaf_key_der.clone(),
        )
        .expect("h3 listener 3");
    assert_eq!(budget.snapshot().connections, 4);

    // Both UDP and TCP MUST reject new admissions while saturated.
    assert_eq!(
        net.listen(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            std::slice::from_ref(&fx.leaf_der),
            fx.leaf_key_der.clone(),
        )
        .err()
        .expect("udp must block")
        .kind(),
        ErrorKind::WouldBlock
    );
    let client_no_retry = RpcV2Client::connect(
        ProviderEndpoint::Remote(tcp_addr),
        ClientConfig {
            retry_policy: slime_net::rpc::RetryPolicy {
                max_attempts: 1,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .with_budget(budget.clone());
    let client_retry = RpcV2Client::connect(
        ProviderEndpoint::Remote(tcp_addr),
        ClientConfig::default(),
    )
    .with_budget(budget.clone());
    let call_rpc = |c: &RpcV2Client| {
        c.call(
            "echo",
            0,
            IdempotencyClass::IdempotentRead,
            None,
            None,
            Deadline::after(now_unix_ms(), 2000),
            &CancellationToken::new(),
            TraceContext::root(1, 1),
            VersionedMessage::new(SchemaVersion::new(1, 0)),
        )
    };
    assert!(matches!(
        call_rpc(&client_no_retry),
        Err(RpcV2Error::RetryExhausted { attempts: 1, ref last_error })
            if matches!(last_error.as_ref(), RpcV2Error::Overloaded)
    ));
    assert!(matches!(
        call_rpc(&client_retry),
        Err(RpcV2Error::RetryExhausted { attempts: 3, ref last_error })
            if matches!(last_error.as_ref(), RpcV2Error::Overloaded)
    ));

    // Freeing only 1 UDP slot allows the client dial (3/4), still leaving server accept saturated (4/4).
    drop(h3_listener_3);
    assert_eq!(budget.snapshot().connections, 3);
    assert!(call_rpc(&client_no_retry).is_err());

    // Freeing a 2nd UDP slot (2/4) gives both the TCP client and server accept room -> succeeds!
    drop(h3_listener_2);
    assert_eq!(budget.snapshot().connections, 2);
    assert!(call_rpc(&client_no_retry).is_ok());

    // Dropping TCP server releases its TCP slot back to 1 UDP slot.
    tcp_server.shutdown();
    drop(tcp_server);
    let snap = budget.snapshot();
    assert_eq!((snap.connections, snap.udp, snap.tcp), (1, 1, 0));
    drop(h3_listener_1);
    assert_eq!(budget.snapshot().connections, 0);

    // Sharing a larger AdmissionBudget MUST NOT widen a narrower NetGrant.
    let big_budget = AdmissionBudget::new(10, 10);
    let narrow_net = Network::with_budget(
        NetGrant::loopback(1),
        Limits::new(Duration::from_secs(3), 4096, 4096).expect("limits"),
        big_budget.clone(),
    );
    let _only = narrow_net
        .listen(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            &[fx.leaf_der.clone(), fx.intermediate_der.clone()],
            fx.leaf_key_der.clone(),
        )
        .expect("first slot within narrow grant");
    assert_eq!(
        narrow_net
            .listen(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                &[fx.leaf_der],
                fx.leaf_key_der,
            )
            .err()
            .expect("narrow grant must still cap at 1")
            .kind(),
        ErrorKind::WouldBlock
    );

    // Worker lease cap enforced and released on drop.
    let w1 = budget.try_reserve_worker().expect("w1");
    let w2 = budget.try_reserve_worker().expect("w2");
    assert_eq!(budget.snapshot().workers, 2);
    assert_eq!(
        budget.try_reserve_worker().err().expect("w3 blocked").kind(),
        ErrorKind::WouldBlock
    );
    drop((w1, w2));
    assert_eq!(budget.snapshot().workers, 0);

    // Direct connection lease accounting check.
    let l1 = budget.try_reserve_connection(TransportKind::Tcp).expect("tcp");
    let l2 = budget.try_reserve_connection(TransportKind::Udp).expect("udp");
    let snap = budget.snapshot();
    assert_eq!((snap.connections, snap.tcp, snap.udp), (2, 1, 1));
    drop((l1, l2));
    assert_eq!(budget.snapshot().connections, 0);
}
