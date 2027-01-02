//! Independent client for using HEAD metadata and a bounded GET on one session.
#![cfg(all(feature = "secure-h3", not(target_arch = "wasm32")))]

use bytes::Bytes;
use http::{Request, Response};
use slime_net::secure_h3::{Client, Limits, Server};
use std::{io, net::UdpSocket, time::Duration};

#[tokio::test(flavor = "current_thread")]
async fn metadata_can_exceed_body_budget_and_a_local_error_keeps_the_session_usable(
) -> Result<(), Box<dyn std::error::Error>> {
    let identity = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
    let cert = [identity.cert.der().to_vec()];
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    let peer = socket.local_addr()?;
    let limits = Limits::new(Duration::from_secs(5), 4096, 4)?;
    let server = Server::new(socket, &cert, identity.signing_key.serialize_der(), limits)?;
    let client = Client::new(UdpSocket::bind("127.0.0.1:0")?, &cert, limits)?;
    let address = format!("localhost:{}", peer.port());
    let url = format!("https://{address}/model?version=2");
    let serve = async {
        let mut session = server.accept().await?;
        let (head, reply) = session.request().await?.expect("HEAD");
        assert_eq!(head.method(), "HEAD");
        assert_eq!(head.uri().query(), Some("version=2"));
        reply
            .send(
                Response::builder()
                    .header("content-length", 4096)
                    .body(Bytes::new())?,
            )
            .await?;
        let (get, reply) = session.request().await?.expect("GET");
        assert_eq!(get.method(), "GET");
        assert_eq!(get.headers()["range"], "bytes=0-3");
        reply
            .send(
                Response::builder()
                    .status(206)
                    .header("content-range", "bytes 0-3/4096")
                    .header("content-length", 4)
                    .body(Bytes::from_static(&[0, 255, 128, 1]))?,
            )
            .await?;
        // Retain the QUIC endpoint until the peer has consumed the final response.
        Ok::<_, Box<dyn std::error::Error>>(session)
    };
    let consume = async {
        let mut session = client.connect(peer, address.parse()?).await?;
        let head = session
            .request(Request::head(&url).body(Bytes::new())?)
            .await?;
        assert_eq!(head.headers()["content-length"], "4096");
        assert!(head.body().bytes.is_empty());
        let oversized = Request::post(&url).body(Bytes::from_static(b"12345"))?;
        let error = session.request(oversized).await.expect_err("5 bytes > 4");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let get = Request::get(&url)
            .header("range", "bytes=0-3")
            .body(Bytes::new())?;
        let part = session.request(get).await?;
        assert_eq!(part.status(), 206);
        assert_eq!(part.body().bytes.as_ref(), &[0, 255, 128, 1]);
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let (_session, ()) = tokio::try_join!(serve, consume)?;
    Ok(())
}
