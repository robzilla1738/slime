#![cfg(all(feature = "secure-h3", not(target_arch = "wasm32")))]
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

use bytes::Bytes;
use http::{Request, Response};
use std::net::SocketAddr;

fn endpoints(limits: Limits) -> (Server, SocketAddr, Client) {
    let identity = rcgen::generate_simple_self_signed(vec!["localhost".into()]).expect("test cert");
    let certs = [identity.cert.der().to_vec()];
    let socket = local();
    let addr = socket.local_addr().expect("bound");
    let server =
        Server::new(socket, &certs, identity.signing_key.serialize_der(), limits).expect("server");
    let client = Client::new(local(), &certs, limits).expect("client");
    (server, addr, client)
}

#[tokio::test]
async fn binary_echo_reuses_connection_and_checks_authority() {
    let (server, addr, client) = endpoints(Limits::default());
    let (incoming, outgoing) = tokio::join!(
        server.accept(),
        client.connect(addr, "localhost".parse().expect("authority"))
    );
    let mut peer = incoming.expect("authenticated server session");
    let mut session = outgoing.expect("trusted peer");
    let payload = Bytes::from(
        (0..=255u8)
            .cycle()
            .take(256 * 1024 + 11)
            .collect::<Vec<_>>(),
    );
    for uri in ["https://elsewhere.local/", "http://localhost/"] {
        let request = Request::post(uri).body(Bytes::new()).expect("request");
        assert!(session.request(request).await.is_err());
    }
    let request = Request::post("https://localhost/echo")
        .body(payload.clone())
        .expect("binary");
    let head = Request::head("https://localhost/meta")
        .body(Bytes::new())
        .expect("head");
    let mut other = session.clone();
    let serve = async {
        for _ in 0..2 {
            let (req, reply) = peer.request().await.expect("receive").expect("stream");
            let data = match req.uri().path() {
                "/echo" => req.into_body().bytes,
                "/meta" => Bytes::new(),
                _ => panic!("unexpected request"),
            };
            reply
                .send(
                    Response::builder()
                        .header("content-length", payload.len())
                        .body(data)
                        .expect("length"),
                )
                .await
                .expect("reply");
        }
    };
    let ((), binary, metadata) = tokio::join!(serve, session.request(request), other.request(head));
    let response = binary.expect("response");
    assert_eq!(response.version(), http::Version::HTTP_3);
    assert_eq!(response.body().bytes, payload);
    assert!(metadata.expect("metadata").body().bytes.is_empty());
}

#[tokio::test]
async fn wrong_name_and_unrelated_issuer_are_rejected() {
    let (server, addr, trusted) = endpoints(Limits::default());
    let (_, _, other) = endpoints(Limits::default());
    for (client, name) in [(trusted, "wrong.invalid"), (other, "localhost")] {
        let (accept, connect) = tokio::join!(
            server.accept(),
            client.connect(addr, name.parse().expect("authority"))
        );
        assert!(connect.is_err());
        assert!(accept.is_err());
    }
}

#[tokio::test]
async fn timeout_and_sender_size_errors_are_explicit() {
    let limits = Limits::new(Duration::from_millis(350), 8192, 4).expect("limits");
    let (server, addr, client) = endpoints(limits);
    let (accept, connect) = tokio::join!(
        server.accept(),
        client.connect(addr, "localhost".parse().expect("authority"))
    );
    let _peer = accept.expect("peer");
    let mut session = connect.expect("authenticated");
    let req = |len| {
        Request::post("https://localhost/data")
            .body(Bytes::from(vec![0; len]))
            .expect("post")
    };
    let err = session.request(req(5)).await.expect_err("limit");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    let err = session
        .request(req(4))
        .await
        .expect_err("server not responding");
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
}

#[tokio::test]
async fn streamed_body_and_trailers_cross_multiple_writes() {
    let (server, addr, client) = endpoints(Limits::default());
    let (accept, connect) = tokio::join!(
        server.accept(),
        client.connect(addr, "localhost".parse().expect("authority"))
    );
    let mut peer = accept.expect("peer");
    let mut session = connect.expect("session");
    let serve = async {
        let (req, reply) = peer.open().await.expect("receive").expect("request");
        let mut reader = req.into_body();
        let mut writer = reply.start(Response::new(())).await.expect("start");
        while let Some(data) = reader.chunk().await.expect("read") {
            writer.write(data).await.expect("echo");
        }
        assert_eq!(reader.trailers().expect("trailers")["x-end"], "done");
        writer.finish(None).await.expect("finish");
    };
    let exchange = async {
        let req = Request::post("https://localhost/data")
            .header("content-length", "6")
            .body(())
            .expect("post");
        let (mut writer, response) = session.open(req).await.expect("open");
        let send = async {
            writer
                .write(Bytes::from_static(b"a\0b"))
                .await
                .expect("first");
            writer
                .write(Bytes::from_static(b"123"))
                .await
                .expect("second");
            let mut trailers = http::HeaderMap::new();
            trailers.insert("x-end", http::HeaderValue::from_static("done"));
            writer.finish(Some(trailers)).await.expect("finish");
        };
        let read = async {
            let response = response.receive().await.expect("response");
            let body = response.into_body().collect().await.expect("body");
            assert_eq!(body.bytes.as_ref(), b"a\0b123");
        };
        tokio::join!(send, read);
    };
    tokio::join!(exchange, serve);
}

#[tokio::test]
async fn cumulative_body_limit_and_short_content_length_fail_closed() {
    let limits = Limits::new(Duration::from_secs(5), 4096, 6).expect("limits");
    let (server, addr, client) = endpoints(limits);
    let (accept, connect) = tokio::join!(
        server.accept(),
        client.connect(addr, "localhost".parse().expect("authority"))
    );
    let _peer = accept.expect("server");
    let mut session = connect.expect("session");
    let request = Request::post("https://localhost/data")
        .body(())
        .expect("post");
    let (mut tx, _rx) = session.open(request).await.expect("stream");
    tx.write(Bytes::from_static(b"abcd")).await.expect("first");
    assert!(tx.write(Bytes::from_static(b"efg")).await.is_err());
    assert!(tx.finish(None).await.is_err());
    let request = Request::post("https://localhost/short")
        .header("content-length", "5")
        .body(())
        .expect("headers");
    let (mut tx, _rx) = session.open(request).await.expect("stream");
    tx.write(Bytes::from_static(b"abcd")).await.expect("first");
    assert_eq!(
        tx.finish(None).await.expect_err("short").kind(),
        std::io::ErrorKind::UnexpectedEof
    );
}
