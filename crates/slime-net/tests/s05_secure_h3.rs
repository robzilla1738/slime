//! Real QUIC peers with ephemeral credentials and no public network access.
use slime_net::secure_h3::{Client, Limits, Server};
use std::net::UdpSocket;
use std::time::Duration;

fn local() -> UdpSocket {
    UdpSocket::bind("127.0.0.1:0").expect("loopback port")
}

#[test]
fn no_trust_anchor_or_bad_identity_never_silently_connects() {
    let limits = Limits::default();
    assert!(Client::new(local(), &[], limits).is_err());
    assert!(Server::new(local(), &[], vec![], limits).is_err());
}

#[test]
fn deadline_and_memory_limits_are_mandatory() {
    assert!(Limits::new(Duration::ZERO, 1024, 8192).is_err());
    assert!(Limits::new(Duration::from_secs(3), 0, 8192).is_err());
    assert!(Limits::new(Duration::from_secs(3), 1024, 0).is_err());
    assert!(Limits::new(Duration::from_secs(3), 1024, 8192).is_ok());
}
