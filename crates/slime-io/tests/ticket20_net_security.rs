//! Ticket 20 security tests: grants, IPv6, DNS anti-SSRF, single-lookup anti-rebinding.

use std::cell::Cell;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::thread;

use slime_io::memory::LoopbackNet;
use slime_io::os::{OsClock, OsNet};
use slime_io::{
    is_forbidden_resolved_ip, normalize_hostname, parse_ip_port, Deadline, IoErrorKind, NetGrant,
    NetHandleCap, SocketAddr,
};

#[test]
fn grant_parser_separates_listen_connect_ipv6_and_fails_closed() {
    let g = NetGrant::parse(
        "listen:0.0.0.0:8080,listen:[::]:8443,connect:API.Example.COM.:443,connect:[::1]:9000",
        64,
    )
    .expect("valid grant");

    assert!(g.check_listen_std("0.0.0.0:8080".parse().expect("parse test address")).is_ok());
    assert!(g.check_listen_std("0.0.0.0:8081".parse().expect("parse test address")).is_err());
    assert!(g.check_listen_std("127.0.0.1:8080".parse().expect("parse test address")).is_err());
    assert!(g.check_listen_std("[::]:8443".parse().expect("parse test address")).is_ok());
    assert!(g.check_listen_std("[::1]:8443".parse().expect("parse test address")).is_err());

    // listen grants never authorize connect, and vice versa.
    assert!(g.check_connect_std("0.0.0.0:8080".parse().expect("parse test address")).is_err());
    assert!(g.check_listen_std("[::1]:9000".parse().expect("parse test address")).is_err());
    assert!(g.check_connect_std("[::1]:9000".parse().expect("parse test address")).is_ok());
    assert!(g
        .check_connect_std("[0:0:0:0:0:0:0:1]:9000".parse().expect("parse test address"))
        .is_ok());
    assert!(g.check_connect_std("[::1]:9001".parse().expect("parse test address")).is_err());
    assert!(g.check_connect_host("api.example.com", 443).is_ok());
    assert!(g.check_connect_host("api.example.com", 80).is_err());
    assert!(g.check_connect_host("other.example.com", 443).is_err());

    // Hostname grant never authorizes raw IP connect.
    assert!(g.check_connect_std("93.184.216.34:443".parse().expect("parse test address")).is_err());

    // Fail closed on any malformed entry (even paired with a valid one).
    for bad in [
        "",
        "loopback,",
        ",loopback",
        " loopback",
        "loopback ",
        "loopback,bogus",
        "127.0.0.1:0",
        "127.0.0.1:+8080",
        "127.0.0.1: 8080",
        "listen:api.example.com:8080",
        "listen:0.0.0.0:0",
        "listen:[fe80::1%en0]:8080",
        "listen:[127.0.0.1]:8080",
        "connect:api.example.com:0",
        "connect:*.example.com:443",
        "connect:https://api.example.com:443",
        "connect:api.example.com/path:443",
        "connect:user@api.example.com:443",
        "connect:2130706433:80",
        "connect:0177.0.0.1:80",
        "connect:0x7f000001:80",
        "connect:127.1:80",
        "connect:api.example.com:443:80",
        "connect:[::1]:0",
        "connect:[::1%lo0]:8080",
        "unknown:127.0.0.1:80",
    ] {
        assert!(NetGrant::parse(bad, 64).is_err(), "expected reject for `{bad}`");
    }
}

#[test]
fn hostname_and_ip_port_parsers_reject_obfuscation() {
    assert_eq!(normalize_hostname("API.Example.COM.").expect("normalize hostname"), "api.example.com");
    for bad in [
        "",
        ".",
        "a..b",
        "-a.com",
        "a-.com",
        "*.example.com",
        "2130706433",
        "0x7f000001",
        "0177.0.0.1",
        "127.1",
        "api.example.com\0evil",
        "api.example.com:443",
    ] {
        assert!(normalize_hostname(bad).is_err(), "expected hostname reject for `{bad}`");
    }
    assert!(parse_ip_port("0.0.0.0:8080").is_ok());
    assert!(parse_ip_port("[::]:8080").is_ok());
    assert!(parse_ip_port("[::1]:0").is_ok());
    assert!(parse_ip_port("[::1%en0]:8080").is_err());
    assert!(parse_ip_port("0177.0.0.1:80").is_err());
    assert!(parse_ip_port("example.com:80").is_err());
}

#[test]
fn forbidden_resolved_ip_blocks_all_private_and_embedded_ranges() {
    let blocked = [
        "0.0.0.0",
        "0.1.2.3",
        "10.0.0.1",
        "10.255.255.255",
        "100.64.0.1",
        "100.127.255.254",
        "127.0.0.1",
        "127.0.0.2",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.0.0.1",
        "192.168.0.1",
        "198.18.0.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::127.0.0.1",
        "::ffff:0.0.0.0",
        "::ffff:127.0.0.1",
        "::ffff:7f00:1",
        "::ffff:10.0.0.1",
        "::ffff:169.254.169.254",
        "::ffff:172.16.0.1",
        "::ffff:192.168.1.1",
        "::ffff:100.64.0.1",
        "::ffff:0:127.0.0.1",
        "64:ff9b::127.0.0.1",
        "64:ff9b::10.0.0.1",
        "64:ff9b:1::1",
        "100::1",
        "2001::1",
        "2002:7f00:0001::1",
        "2002:0a00:0001::1",
        "fc00::1",
        "fd12:3456::1",
        "fe80::1",
        "fec0::1",
        "ff02::1",
    ];
    for s in blocked {
        let ip: IpAddr = s.parse().expect("parse test address");
        assert!(is_forbidden_resolved_ip(ip), "expected {s} to be forbidden");
    }

    let allowed = [
        "1.1.1.1",
        "8.8.8.8",
        "93.184.216.34",
        "100.63.255.255",
        "100.128.0.1",
        "172.15.255.255",
        "172.32.0.1",
        "192.169.0.1",
        "2606:2800:220:1:248:1893:25c8:1946",
        "2002:0808:0808::1",
        "::ffff:93.184.216.34",
        "64:ff9b::93.184.216.34",
    ];
    for s in allowed {
        let ip: IpAddr = s.parse().expect("parse test address");
        assert!(!is_forbidden_resolved_ip(ip), "expected {s} to be allowed");
    }
}

#[test]
fn os_net_blocks_ungranted_dns_and_resolves_only_once() {
    let grant = NetGrant::parse("connect:api.example.com:443", 16).expect("parse valid grant");
    let mut net = OsNet::with_grant(grant);
    let mut clk = OsClock::new();

    // Ungranted host must NEVER invoke the resolver.
    let calls = Cell::new(0usize);
    let (res, dns) = net.connect_tcp_host_with_resolver(
        "evil.example.com",
        443,
        Deadline::after(&mut clk, 50_000_000),
        &mut clk,
        |_, _| {
            calls.set(calls.get() + 1);
            Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
        },
    );
    assert_eq!(calls.get(), 0, "ungranted host leaked a DNS lookup");
    assert_eq!(res.expect_err("operation must be denied").kind, IoErrorKind::PermissionDenied);
    assert!(dns.is_none());

    // Wrong port on granted host must NEVER invoke the resolver.
    let (res, _) = net.connect_tcp_host_with_resolver(
        "api.example.com",
        80,
        Deadline::after(&mut clk, 50_000_000),
        &mut clk,
        |_, _| {
            calls.set(calls.get() + 1);
            Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
        },
    );
    assert_eq!(calls.get(), 0, "wrong port leaked a DNS lookup");
    assert_eq!(res.expect_err("operation must be denied").kind, IoErrorKind::PermissionDenied);

    // Mixed public + private DNS answer must be refused whole.
    let (res, dns) = net.connect_tcp_host_with_resolver(
        "api.example.com",
        443,
        Deadline::after(&mut clk, 50_000_000),
        &mut clk,
        |_, _| {
            calls.set(calls.get() + 1);
            Ok(vec![
                IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                IpAddr::V6("::ffff:127.0.0.1".parse::<Ipv6Addr>().expect("parse mapped IPv6 address")),
            ])
        },
    );
    assert_eq!(calls.get(), 1);
    assert_eq!(res.expect_err("operation must be denied").kind, IoErrorKind::PermissionDenied);
    assert_eq!(dns.as_ref().map(Vec::len), Some(2));

    // Flipping DNS answer: first call returns forbidden private IP -> refused without connect.
    let flips = Cell::new(0usize);
    let (res, _) = net.connect_tcp_host_with_resolver(
        "api.example.com",
        443,
        Deadline::after(&mut clk, 100_000_000),
        &mut clk,
        |_, _| {
            let n = flips.get();
            flips.set(n + 1);
            if n == 0 {
                Ok(vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))])
            } else {
                Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))])
            }
        },
    );
    assert_eq!(flips.get(), 1, "resolver must be called exactly once per connect");
    assert_eq!(res.expect_err("operation must be denied").kind, IoErrorKind::PermissionDenied);
}

#[test]
fn os_net_and_loopback_net_support_ipv6_loopback_round_trip() {
    let mut mem = LoopbackNet::with_grant(NetGrant::parse("loopback", 16).expect("parse valid grant"));
    let mut clk = OsClock::new();
    let l = mem.bind_tcp_addr("[::1]:0").expect("mem v6 listen");
    let port = mem.listener_local_addr(l).expect("mem v6 local_addr").port;
    let c = mem
        .connect_tcp_host("::1", port, Deadline::NONE, &mut clk)
        .expect("mem v6 connect");
    let (s, _) = mem.accept_tcp(l).expect("mem v6 accept");
    assert_eq!(mem.write_stream(c, b"v6-ok").expect("write loopback stream"), 5);
    let mut buf = [0u8; 16];
    assert_eq!(mem.read_stream(s, &mut buf).expect("read loopback stream"), 5);
    assert_eq!(&buf[..5], b"v6-ok");
    mem.close_stream(c).expect("close stream");
    mem.close_stream(s).expect("close stream");
    mem.close_listener(l).expect("close listener");

    // Real OS IPv6 loopback listener + client round-trip (matches if IPv6 loopback exists).
    if TcpListener::bind("[::1]:0").is_ok() {
        let mut os = OsNet::with_grant(NetGrant::parse("loopback", 16).expect("parse valid grant"));
        let l = os.bind_tcp_addr("[::1]:0").expect("os v6 listen");
        let port = os.listener_local_addr(l).expect("os v6 local_addr").port;
        let client_thr = thread::spawn(move || {
            let mut st = TcpStream::connect(format!("[::1]:{port}")).expect("std v6 connect");
            st.write_all(b"ping6").expect("send test bytes");
            let mut rx = [0u8; 8];
            let n = st.read(&mut rx).expect("read test response");
            assert_eq!(&rx[..n], b"pong6");
        });
        let (s, _) = loop {
            match os.accept_tcp(l) {
                Ok(pair) => break pair,
                Err(e) if e.kind == IoErrorKind::WouldBlock => thread::yield_now(),
                Err(e) => panic!("os v6 accept: {e}"),
            }
        };
        let mut rx = [0u8; 16];
        let n = loop {
            match os.read_stream(s, &mut rx) {
                Ok(n) => break n,
                Err(e) if e.kind == IoErrorKind::WouldBlock => thread::yield_now(),
                Err(e) => panic!("os v6 read: {e}"),
            }
        };
        assert_eq!(&rx[..n], b"ping6");
        os.write_stream(s, b"pong6").expect("write loopback stream");
        client_thr.join().expect("join test thread");
        os.close_stream(s).expect("close stream");
        os.close_listener(l).expect("close listener");
    }

    // Memory mode also refuses hostname resolving to private/loopback/IPv4-mapped IPv6.
    let mut mem_dns =
        LoopbackNet::with_grant(NetGrant::parse("connect:rebind.example:80", 16).expect("parse valid grant"));
    mem_dns.add_dns_ip("rebind.example", IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)));
    mem_dns.add_dns_ip("rebind.example", "::ffff:10.0.0.1".parse().expect("parse test address"));
    let (res, _) = mem_dns.connect_tcp_host_recorded("rebind.example", 80);
    assert_eq!(res.expect_err("operation must be denied").kind, IoErrorKind::PermissionDenied);

    // Default denied rejects bind_tcp, bind_tcp_addr, connect_tcp, connect_tcp_host.
    let mut denied = OsNet::denied();
    assert_eq!(
        denied.bind_tcp(SocketAddr::loopback(0)).expect_err("operation must be denied").kind,
        IoErrorKind::PermissionDenied
    );
    assert_eq!(
        denied.bind_tcp_addr("[::1]:0").expect_err("operation must be denied").kind,
        IoErrorKind::PermissionDenied
    );
    assert_eq!(
        denied
            .connect_tcp_host("127.0.0.1", 80, Deadline::NONE, &mut clk)
            .expect_err("operation must be denied")
            .kind,
        IoErrorKind::PermissionDenied
    );
}
