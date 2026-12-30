//! S03 baseline proof: OsNet DNS resolution must honor caller deadlines and avoid
//! blocking indefinitely when the resolver stalls.

use std::net::IpAddr;
use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};
use std::time::{Duration, Instant};

use slime_io::os::{OsClock, OsNet};
use slime_io::{Deadline, IoErrorKind, NetGrant};

#[test]
fn control_fast_dns_succeeds_and_ungranted_skips_resolver() {
    let grant = NetGrant::parse("connect:api.example.com:443", 16).expect("grant");
    let mut net = OsNet::with_grant(grant);
    let mut clock = OsClock::new();
    let calls = AtomicUsize::new(0);

    let (res, _) = net.connect_tcp_host_with_resolver(
        "blocked.example.com",
        443,
        Deadline::after(&mut clock, 50_000_000),
        &mut clock,
        |_, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![IpAddr::from([93, 184, 216, 34])])
        },
    );
    assert_eq!(res.expect_err("ungranted host should be denied").kind, IoErrorKind::PermissionDenied);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // Granted host returning forbidden loopback IP must still be denied before connect.
    let (res2, ips) = net.connect_tcp_host_with_resolver(
        "api.example.com",
        443,
        Deadline::after(&mut clock, 50_000_000),
        &mut clock,
        |_, _| Ok(vec![IpAddr::from([127, 0, 0, 1])]),
    );
    assert_eq!(res2.expect_err("forbidden loopback IP should be denied").kind, IoErrorKind::PermissionDenied);
    assert_eq!(ips, Some(vec![IpAddr::from([127, 0, 0, 1])]));
}

#[test]
fn dns_resolution_respects_caller_deadline() {
    let grant = NetGrant::parse("connect:slow.example.com:443", 16).expect("grant");
    let mut net = OsNet::with_grant(grant);
    let mut clock = OsClock::new();
    let finished = Arc::new(AtomicBool::new(false));
    let done_flag = Arc::clone(&finished);

    let start = Instant::now();
    let (res, _) = net.connect_tcp_host_with_resolver_timed(
        "slow.example.com",
        443,
        Deadline::after(&mut clock, 50_000_000),
        &mut clock,
        move |_, _| {
            std::thread::sleep(Duration::from_millis(450));
            done_flag.store(true, Ordering::Release);
            Ok(vec![IpAddr::from([93, 184, 216, 34])])
        },
    );
    let elapsed = start.elapsed();

    assert_eq!(
        res.expect_err("stalled DNS should time out").kind,
        IoErrorKind::TimedOut,
        "stalled DNS must time out instead of waiting for resolver (elapsed={elapsed:?})"
    );
    assert!(
        elapsed < Duration::from_millis(250),
        "DNS did not honor 50ms caller deadline (elapsed={elapsed:?})"
    );
    // Wait for background resolver to finish cleanly without panic/UAF.
    for _ in 0..80 {
        if finished.load(Ordering::Acquire) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(finished.load(Ordering::Acquire), "stalled resolver should finish cleanly");
}

#[test]
fn panicking_resolvers_do_not_poison_dns_pool() {
    let grant = NetGrant::parse("connect:panic.example.com:443", 16).expect("grant");
    let mut net = OsNet::with_grant(grant);
    let mut clock = OsClock::new();

    for _ in 0..4 {
        let (res, _) = net.connect_tcp_host_with_resolver_timed(
            "panic.example.com",
            443,
            Deadline::after(&mut clock, 500_000_000),
            &mut clock,
            |_, _| panic!("intentional DNS resolver panic"),
        );
        assert_eq!(res.expect_err("panicking resolver should fail").kind, IoErrorKind::Io);
    }

    // Subsequent call must still run on a live worker and return PermissionDenied (not TimedOut).
    let start = Instant::now();
    let (res, ips) = net.connect_tcp_host_with_resolver_timed(
        "panic.example.com",
        443,
        Deadline::after(&mut clock, 500_000_000),
        &mut clock,
        |_, _| Ok(vec![IpAddr::from([127, 0, 0, 1])]),
    );
    assert_eq!(
        res.expect_err("post-panic lookup should run and reject loopback").kind,
        IoErrorKind::PermissionDenied
    );
    assert_eq!(ips, Some(vec![IpAddr::from([127, 0, 0, 1])]));
    assert!(start.elapsed() < Duration::from_millis(250));
}
