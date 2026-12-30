//! Independent blind adversarial tests for S03 `slime-io` OS DNS helper pool.
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use slime_io::grant::NetGrant;
use slime_io::os::{OsClock, OsNet};
use slime_io::{ClockCap, Deadline, IoErrorKind};

#[test]
fn timed_dns_enforces_anti_ssrf_and_would_block_and_expired_deadline() {
    let mut clock = OsClock::new();
    let grant = NetGrant::parse(
        "connect:a.example.test:8080,connect:meta.example.test:8080",
        8,
    )
    .expect("grant");
    let mut net = OsNet::with_grant(grant);

    // Non-blocking deadline (0) rejects immediately without calling resolver.
    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    let (res, ips) = net.connect_tcp_host_with_resolver_timed(
        "a.example.test",
        8080,
        Deadline { at_ns: 0 },
        &mut clock,
        move |_, _| {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
        },
    );
    assert_eq!(res.expect_err("would block").kind, IoErrorKind::WouldBlock);
    assert!(ips.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // Already-expired deadline rejects immediately without calling resolver.
    let c = Arc::new(AtomicUsize::new(0));
    let past = clock.now_ns().saturating_sub(1);
    let (res, _) = net.connect_tcp_host_with_resolver_timed(
        "a.example.test",
        8080,
        Deadline { at_ns: past },
        &mut clock,
        move |_, _| {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
        },
    );
    assert_eq!(res.expect_err("timed out").kind, IoErrorKind::TimedOut);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // Anti-SSRF still blocks cloud metadata IP on timed DNS path.
    let dl = Deadline {
        at_ns: clock.now_ns() + 500_000_000,
    };
    let (res, ips) = net.connect_tcp_host_with_resolver_timed(
        "meta.example.test",
        8080,
        dl,
        &mut clock,
        |_, _| Ok(vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))]),
    );
    assert_eq!(res.expect_err("ssrf").kind, IoErrorKind::PermissionDenied);
    assert_eq!(ips.expect("recorded ips").len(), 1);
}

#[test]
fn timed_dns_panicking_resolver_does_not_permanently_poison_global_pool() {
    let mut clock = OsClock::new();
    let grant = NetGrant::parse(
        "connect:p0.panic.test:8080,connect:p1.panic.test:8080,connect:p2.panic.test:8080,connect:p3.panic.test:8080,connect:p4.panic.test:8080,connect:ok.panic.test:8080",
        8,
    )
    .expect("grant");
    let mut net = OsNet::with_grant(grant);

    // Trigger 5 panicking resolvers (> DNS_MAX_WORKERS = 4).
    for i in 0..5 {
        let dl = Deadline {
            at_ns: clock.now_ns() + 300_000_000,
        };
        let (res, _) = net.connect_tcp_host_with_resolver_timed(
            &format!("p{i}.panic.test"),
            8080,
            dl,
            &mut clock,
            |_, _| panic!("simulated resolver panic"),
        );
        let err = res.expect_err("panic must fail call");
        assert!(
            err.kind == IoErrorKind::Io || err.kind == IoErrorKind::TimedOut,
            "unexpected error kind: {:?}",
            err.kind
        );
    }

    // A subsequent fast resolver MUST still complete well before its deadline.
    let t0 = Instant::now();
    let dl = Deadline {
        at_ns: clock.now_ns() + 500_000_000,
    };
    let (res, ips) = net.connect_tcp_host_with_resolver_timed(
        "ok.panic.test",
        8080,
        dl,
        &mut clock,
        |_, _| Ok(Vec::new()),
    );
    let elapsed = t0.elapsed();
    assert_eq!(
        res.expect_err("empty dns").kind,
        IoErrorKind::NotFound,
        "global DNS pool poisoned after panics (elapsed={elapsed:?})"
    );
    assert_eq!(ips, Some(Vec::new()));
    assert!(elapsed < Duration::from_millis(250));
}
