//! Independent adversarial review suite for S05 completion (`AdmissionBudget`
//! sharing across `OsNet` + `Provider` and `H3` per-stream deadline boundaries).

use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use slime_io::admission::{AdmissionBudget, TransportKind};
use slime_io::os::OsNet;
use slime_io::{IoErrorKind, NetCap, NetGrant, NetHandleCap, SocketAddr};
use slime_net::secure_h3::Provider;

#[test]
fn admission_budget_zero_cap_and_multithreaded_stress_never_oversubscribes() {
    let zero = AdmissionBudget::new(0, 0);
    assert_eq!(
        zero.try_reserve_connection(TransportKind::Tcp)
            .err()
            .map(|e| e.kind()),
        Some(io::ErrorKind::WouldBlock)
    );
    assert_eq!(
        zero.try_reserve_connection(TransportKind::Udp)
            .err()
            .map(|e| e.kind()),
        Some(io::ErrorKind::WouldBlock)
    );
    assert_eq!(
        zero.try_reserve_worker().err().map(|e| e.kind()),
        Some(io::ErrorKind::WouldBlock)
    );

    let budget = AdmissionBudget::new(3, 2);
    let max_seen_conn = Arc::new(AtomicUsize::new(0));
    let max_seen_work = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for tid in 0..8usize {
        let b = budget.clone();
        let mc = Arc::clone(&max_seen_conn);
        let mw = Arc::clone(&max_seen_work);
        handles.push(thread::spawn(move || {
            for iter in 0..400usize {
                let kind = if (tid + iter) % 2 == 0 {
                    TransportKind::Tcp
                } else {
                    TransportKind::Udp
                };
                if let Ok(lease) = b.try_reserve_connection_capped(kind, 3) {
                    let s = b.snapshot();
                    mc.fetch_max(s.connections, Ordering::SeqCst);
                    assert!(s.connections <= 3, "oversubscribed connections: {s:?}");
                    thread::yield_now();
                    drop(lease);
                }
                if let Ok(w) = b.try_reserve_worker() {
                    let s = b.snapshot();
                    mw.fetch_max(s.workers, Ordering::SeqCst);
                    assert!(s.workers <= 2, "oversubscribed workers: {s:?}");
                    thread::yield_now();
                    drop(w);
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("stress thread");
    }
    assert!(max_seen_conn.load(Ordering::SeqCst) <= 3);
    assert!(max_seen_work.load(Ordering::SeqCst) <= 2);
    let fin = budget.snapshot();
    assert_eq!((fin.connections, fin.tcp, fin.udp, fin.workers), (0, 0, 0, 0));
}

#[test]
fn os_net_legacy_and_h3_share_budget_bidirectionally() {
    let budget = AdmissionBudget::new(2, 2);
    let grant = NetGrant::loopback(2);
    let mut net = OsNet::with_grant_and_budget(grant.clone(), budget.clone());
    let mut h3 = Provider::with_budget(grant, Duration::from_secs(5), budget.clone())
        .expect("provider");

    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).expect("cert");
    let cert_der = cert.cert.der().to_vec();
    let key_der = cert.signing_key.serialize_der();

    // Fill both slots via legacy NetCap tcp_listen + udp_bind; H3 listen must fail closed.
    let tl = net.tcp_listen(SocketAddr::loopback(0)).expect("tcp_listen 1");
    let u1 = net.udp_bind(SocketAddr::loopback(0)).expect("udp_bind 2");
    assert_eq!(budget.snapshot().connections, 2);
    assert_eq!(
        h3.listen("127.0.0.1:0", cert_der.clone(), key_der.clone())
            .expect_err("h3 listen must fail when NetCap fills budget")
            .kind(),
        io::ErrorKind::WouldBlock
    );

    // Free one slot; H3 listen succeeds and blocks both NetCap and NetHandleCap.
    net.udp_close(u1);
    let hl = h3
        .listen("127.0.0.1:0", cert_der.clone(), key_der)
        .expect("h3 listen takes slot 2");
    assert_eq!(budget.snapshot().connections, 2);
    assert_eq!(
        net.bind_tcp(SocketAddr::loopback(0))
            .err()
            .map(|e| e.kind),
        Some(IoErrorKind::LimitExceeded)
    );
    assert_eq!(
        net.udp_bind(SocketAddr::loopback(0))
            .err()
            .map(|e| e.kind),
        Some(IoErrorKind::LimitExceeded)
    );

    // Error paths must not leak leases.
    assert!(h3.connect("127.0.0.1:1", cert_der).is_err());
    assert_eq!(budget.snapshot().connections, 2);

    h3.close(hl).expect("close h3 listener");
    net.listener_close(tl);
    let fin = budget.snapshot();
    assert_eq!((fin.connections, fin.tcp, fin.udp, fin.workers), (0, 0, 0, 0));
}

#[test]
fn h3_deadline_boundaries_wrong_handles_and_timeout_recovery() {
    let budget = AdmissionBudget::new(4, 2);
    let grant = NetGrant::loopback(4);
    let mut h3 = Provider::with_budget(grant, Duration::from_secs(5), budget.clone())
        .expect("provider");

    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).expect("cert");
    let cert_der = cert.cert.der().to_vec();
    let key_der = cert.signing_key.serialize_der();
    let listener = h3
        .listen("127.0.0.1:0", cert_der.clone(), key_der)
        .expect("listen");
    let addr = h3.address(listener).expect("addr");

    let mut srv_p = h3.clone();
    let acc = thread::spawn(move || srv_p.accept(listener));
    let client = h3.connect(&addr, cert_der).expect("connect");
    let server = acc.join().expect("join").expect("accept");

    // Boundary invalid timeouts: zero, sub-millisecond, VarInt overflow (1<<62 ms), Duration::MAX.
    for bad in [
        Duration::ZERO,
        Duration::from_nanos(999_999),
        Duration::from_millis(1u64 << 62),
        Duration::MAX,
    ] {
        assert_eq!(
            h3.open_with_deadline(client, "GET", "/", &[], bad)
                .expect_err("bad open deadline")
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            h3.receive_with_deadline(server, bad)
                .expect_err("bad receive deadline")
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    // Wrong handle kinds and stale handles must fail cleanly without leaking permits.
    let ok_dur = Duration::from_secs(2);
    assert!(h3.open_with_deadline(server, "GET", "/", &[], ok_dur).is_err());
    assert!(h3.receive_with_deadline(client, ok_dur).is_err());
    assert!(h3.open_with_deadline(listener, "GET", "/", &[], ok_dur).is_err());
    assert!(h3.receive_with_deadline(listener, ok_dur).is_err());
    assert!(h3.open_with_deadline(u64::MAX, "GET", "/", &[], ok_dur).is_err());
    assert!(h3.receive_with_deadline(u64::MAX, ok_dur).is_err());

    // Timeout on idle server connection must return TimedOut and leave session usable.
    assert_eq!(
        h3.receive_with_deadline(server, Duration::from_millis(80))
            .expect_err("idle receive timeout")
            .kind(),
        io::ErrorKind::TimedOut
    );
    let req_c = h3
        .open_with_deadline(client, "GET", "/after-timeout", &[], Duration::from_secs(3))
        .expect("open after timeout");
    h3.finish(req_c, &[]).expect("finish req");
    let req_s = h3
        .receive_with_deadline(server, Duration::from_secs(3))
        .expect("receive after timeout");
    h3.respond(req_s, 204, &[]).expect("respond");
    h3.finish(req_s, &[]).expect("finish resp");
    h3.response(req_c).expect("client response");

    h3.close(req_c).expect("close req_c");
    h3.close(req_s).expect("close req_s");
    h3.close(server).expect("close server");
    h3.close(client).expect("close client");
    h3.close(listener).expect("close listener");
    let fin = budget.snapshot();
    assert_eq!((fin.connections, fin.tcp, fin.udp, fin.workers), (0, 0, 0, 0));
}
