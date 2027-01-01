#![cfg(all(feature = "secure-h3", not(target_arch = "wasm32")))]
//! Real, local HTTP/3 endpoints confined by the runtime's Net grant.
use http::Request;
use slime_io::NetGrant;
use slime_net::secure_h3::{Limits, Network};
use std::{io::ErrorKind, net::SocketAddr, time::Duration};

fn local() -> SocketAddr {
    "127.0.0.1:0".parse().expect("valid loopback fixture")
}

fn denied<T>(result: std::io::Result<T>, expected: ErrorKind) {
    assert_eq!(result.err().expect("operation must fail").kind(), expected);
}

#[tokio::test]
async fn denies_before_socket_setup_or_dns() {
    let net = Network::new(
        NetGrant::parse("connect:localhost:443", 2).expect("valid loopback fixture"),
        Limits::default(),
    );
    denied(
        net.listen(local(), &[], vec![]),
        ErrorKind::PermissionDenied,
    );
    for host in ["127.0.0.1", "[::1]", "localhost:81", "localhost"] {
        denied(
            net.connect(host.parse().expect("valid loopback fixture"), &[])
                .await,
            ErrorKind::PermissionDenied,
        );
    }
    for host in [
        "localhost:0",
        "localhost:65536",
        "user@localhost",
        "localhost:",
    ] {
        denied(
            net.connect(host.parse().expect("valid loopback fixture"), &[])
                .await,
            ErrorKind::InvalidInput,
        );
    }
}

#[tokio::test]
async fn listener_and_detached_streams_hold_the_same_budget() {
    let id = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])
        .expect("valid loopback fixture");
    let cert = [id.cert.der().to_vec()];
    let key = id.signing_key.serialize_der();
    let net = Network::new(NetGrant::loopback(3), Limits::default());
    let listener = net
        .listen(local(), &cert, key.clone())
        .expect("valid loopback fixture");
    let addr = listener
        .local_addr()
        .expect("valid loopback fixture")
        .to_string();
    let copy = net.clone();
    let (client, peer) = tokio::join!(
        copy.connect(addr.parse().expect("valid loopback fixture"), &cert),
        listener.accept()
    );
    let mut client = client.expect("valid loopback fixture");
    let mut peer = peer.expect("valid loopback fixture");
    let request = Request::post(format!("https://{addr}/"))
        .body(())
        .expect("valid loopback fixture");
    let (mut writer, response) = client.open(request).await.expect("valid loopback fixture");
    writer
        .write("body".into())
        .await
        .expect("valid loopback fixture");
    let (request, reply) = peer
        .open()
        .await
        .expect("valid loopback fixture")
        .expect("valid loopback fixture");
    drop((peer, client));
    denied(
        net.listen(local(), &cert, key.clone()),
        ErrorKind::WouldBlock,
    );
    drop((response, request));
    denied(
        net.listen(local(), &cert, key.clone()),
        ErrorKind::WouldBlock,
    );
    drop(writer);
    let extra = net
        .listen(local(), &cert, key.clone())
        .expect("valid loopback fixture");
    denied(
        net.listen(local(), &cert, key.clone()),
        ErrorKind::WouldBlock,
    );
    drop(reply);
    net.listen(local(), &cert, key)
        .expect("valid loopback fixture");
    drop(extra);
}

#[tokio::test]
async fn canceled_accept_and_failed_construction_release_slots() {
    let id = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()])
        .expect("valid loopback fixture");
    let cert = [id.cert.der().to_vec()];
    let key = id.signing_key.serialize_der();
    let net = Network::new(NetGrant::loopback(2), Limits::default());
    let listener = net
        .listen(local(), &cert, key.clone())
        .expect("valid loopback fixture");
    assert!(
        tokio::time::timeout(Duration::from_millis(10), listener.accept())
            .await
            .is_err()
    );
    denied(net.listen(local(), &[], vec![]), ErrorKind::InvalidInput);
    let _other = net
        .listen(local(), &cert, key)
        .expect("valid loopback fixture");
    denied(listener.accept().await, ErrorKind::WouldBlock);
}
