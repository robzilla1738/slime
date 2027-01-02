//! Proof-first tests verifying `OsNet` shares an `AdmissionBudget` across TCP
//! listeners, accepted/connected streams, legacy `NetCap` sockets, and DNS workers.

use std::io;
use std::net::IpAddr;
use std::sync::mpsc;
use std::time::Duration;

use slime_io::admission::{AdmissionBudget, TransportKind};
use slime_io::memory::FixedClock;
use slime_io::os::OsNet;
use slime_io::{Deadline, IoErrorKind, NetCap, NetGrant, NetHandleCap, SocketAddr};

#[test]
fn os_net_shares_admission_budget_across_listeners_streams_and_legacy_sockets() {
    let budget = AdmissionBudget::new(3, 2);
    let grant = NetGrant::loopback(3);
    let mut net = OsNet::with_grant_and_budget(grant, budget.clone());

    let listener = net
        .bind_tcp(SocketAddr::loopback(0))
        .expect("bind listener uses slot 1");
    let addr = net.listener_local_addr(listener).expect("local_addr");
    assert_eq!(budget.snapshot().connections, 1);
    assert_eq!(budget.snapshot().tcp, 1);

    let client = net.connect_tcp(addr).expect("connect uses slot 2");
    assert_eq!(budget.snapshot().connections, 2);
    assert_eq!(budget.snapshot().tcp, 2);

    // Reserve the last slot externally as UDP/H3; OsNet accept must now fail closed.
    let udp_lease = budget
        .try_reserve_connection(TransportKind::Udp)
        .expect("udp uses slot 3");
    assert_eq!(budget.snapshot().connections, 3);
    assert_eq!(budget.snapshot().udp, 1);

    let err = net
        .accept_tcp(listener)
        .expect_err("accept must fail closed when shared budget is saturated");
    assert_eq!(err.kind, IoErrorKind::LimitExceeded);

    // Legacy NetCap UDP bind must also honor the shared budget.
    let err = net
        .udp_bind(SocketAddr::loopback(0))
        .expect_err("legacy udp_bind must fail closed when shared budget is saturated");
    assert_eq!(err.kind, IoErrorKind::LimitExceeded);

    // Releasing the external UDP lease frees slot 3 for OsNet accept.
    drop(udp_lease);
    let mut accepted = None;
    for _ in 0..100 {
        match net.accept_tcp(listener) {
            Ok(pair) => {
                accepted = Some(pair.0);
                break;
            }
            Err(e) if e.kind == IoErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("accept uses slot 3: {e:?}"),
        }
    }
    let accepted = accepted.expect("accepted connection arrived");
    assert_eq!(budget.snapshot().connections, 3);
    assert_eq!(budget.snapshot().tcp, 3);
    assert_eq!(budget.snapshot().udp, 0);

    net.close_stream(accepted).expect("close accepted");
    net.close_stream(client).expect("close client");
    net.close_listener(listener).expect("close listener");
    assert_eq!(budget.snapshot().connections, 0);
    assert_eq!(budget.snapshot().tcp, 0);

    // Legacy NetCap sockets release their leases on close.
    let udp = net.udp_bind(SocketAddr::loopback(0)).expect("udp bind");
    assert_eq!(budget.snapshot().connections, 1);
    assert_eq!(budget.snapshot().udp, 1);
    net.udp_close(udp);
    assert_eq!(budget.snapshot().connections, 0);
    assert_eq!(budget.snapshot().udp, 0);
}

#[test]
fn os_net_budget_cannot_widen_narrow_grant_and_tracks_dns_workers() {
    let big_budget = AdmissionBudget::new(10, 1);
    let narrow_grant = NetGrant::loopback_with_dns(1);
    let mut net = OsNet::with_grant_and_budget(narrow_grant, big_budget.clone());

    let l1 = net.bind_tcp(SocketAddr::loopback(0)).expect("l1 fits grant=1");
    let err = net
        .bind_tcp(SocketAddr::loopback(0))
        .expect_err("larger shared budget must not widen grant.max_connections=1");
    assert_eq!(err.kind, IoErrorKind::LimitExceeded);
    net.close_listener(l1).expect("close l1");
    assert_eq!(big_budget.snapshot().connections, 0);

    // While the single worker lease is held, timed DNS resolution must fail closed.
    let worker_lease = big_budget.try_reserve_worker().expect("hold sole worker");
    assert_eq!(big_budget.snapshot().workers, 1);
    let mut dns_net = OsNet::with_grant_and_budget(
        NetGrant::parse("connect:example.test:80", 2).expect("dns grant"),
        big_budget.clone(),
    );
    let mut clock = FixedClock::new(1_000_000, 0);
    let dl = Deadline::after(&mut clock, 500_000_000);
    let (res, _) =
        dns_net.connect_tcp_host_with_resolver_timed("example.test", 80, dl, &mut clock, |_h, _p| {
            Ok(vec![IpAddr::from([93, 184, 216, 34])])
        });
    assert_eq!(res.expect_err("worker exhaustion").kind, IoErrorKind::LimitExceeded);
    drop(worker_lease);

    // Timed DNS holds its worker lease until the blocking resolver exits.
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let budget_bg = big_budget.clone();
    let handle = std::thread::spawn(move || {
        let mut net_bg = OsNet::with_grant_and_budget(
            NetGrant::parse("connect:example.test:80", 2).expect("dns grant"),
            budget_bg,
        );
        let mut clk = FixedClock::new(1_000_000, 0);
        let dl = Deadline::after(&mut clk, 50_000_000);
        net_bg.connect_tcp_host_with_resolver_timed("example.test", 80, dl, &mut clk, move |_, _| {
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(2));
            Ok(Vec::new())
        })
    });
    started_rx.recv_timeout(Duration::from_secs(2)).expect("dns started");
    assert_eq!(big_budget.snapshot().workers, 1);
    assert_eq!(
        big_budget
            .try_reserve_worker()
            .err()
            .expect("worker held by in-flight dns")
            .kind(),
        io::ErrorKind::WouldBlock
    );
    let _ = release_tx.send(());
    let (timed_res, _) = handle.join().expect("join dns");
    assert!(timed_res.is_err());
    // Wait briefly for the worker thread to drop its lease after unblocking.
    for _ in 0..50 {
        if big_budget.snapshot().workers == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(big_budget.snapshot().workers, 0);
}
