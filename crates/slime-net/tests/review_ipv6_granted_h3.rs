//! Independent native consumer using an exact IPv6 grant and no DNS.
#![cfg(all(feature = "secure-h3", not(target_arch = "wasm32")))]

use bytes::Bytes;
use http::{Request, Response};
use slime_io::{HostPattern, NetGrant, NetRule, PortSpec};
use slime_net::secure_h3::{Limits, Network};
use std::{error::Error, io::ErrorKind, net::SocketAddr, time::Duration};

#[tokio::test(flavor = "current_thread")]
async fn exact_ipv6_grant_survives_accept_cancellation_and_session_clones(
) -> Result<(), Box<dyn Error>> {
    let id = rcgen::generate_simple_self_signed(vec!["::1".into()])?;
    let roots = [id.cert.der().to_vec()];
    let limits = Limits::new(Duration::from_secs(5), 16384, 1024)?;
    let server = Network::new(NetGrant::loopback(2), limits);
    let listener = server.listen("[::1]:0".parse()?, &roots, id.signing_key.serialize_der())?;
    let addr = listener.local_addr()?;
    assert!(addr.is_ipv6() && addr.ip().is_loopback());
    assert_ne!(addr.port(), 0);
    // A dropped pending accept must return its lease for the real peer.
    assert!(
        tokio::time::timeout(Duration::from_millis(5), listener.accept())
            .await
            .is_err()
    );
    let client = Network::new(
        NetGrant {
            connect_rules: vec![NetRule {
                host: HostPattern::Ip(addr.ip()),
                port: PortSpec::Exact(addr.port()),
            }],
            max_connections: 1,
            ..NetGrant::denied()
        },
        limits,
    );
    let other_port = if addr.port() == u16::MAX {
        1
    } else {
        addr.port() + 1
    };
    let wrong = SocketAddr::new(addr.ip(), other_port);
    for refused in [wrong.to_string(), format!("localhost:{}", addr.port())] {
        let denied = client.connect(refused.parse()?, &roots).await;
        assert!(matches!(denied, Err(e) if e.kind() == ErrorKind::PermissionDenied));
    }
    let authority = addr.to_string().parse()?;
    let (mut inbound, original) =
        tokio::try_join!(listener.accept(), client.connect(authority, &roots))?;
    let mut session = original.clone();
    drop(original);
    let second = client
        .clone()
        .connect(addr.to_string().parse()?, &roots)
        .await;
    assert!(matches!(second, Err(e) if e.kind() == ErrorKind::WouldBlock));
    let wrong_request = Request::get(format!("https://{wrong}/other")).body(Bytes::new())?;
    assert!(session.request(wrong_request).await.is_err());

    let body = Bytes::from_static(b"\0\xff\xfe\r\nIPv6");
    let request = Request::post(format!("https://{addr}/binary?part=2")).body(body.clone())?;
    let serve = async {
        let (received, reply) = inbound.request().await?.ok_or("expected request")?;
        assert_eq!(received.uri().query(), Some("part=2"));
        assert_eq!(received.body().bytes, body);
        reply
            .send(Response::new(received.into_body().bytes))
            .await?;
        Ok::<(), Box<dyn Error>>(())
    };
    let (sent, response) = tokio::join!(serve, session.request(request));
    sent?;
    assert_eq!(response?.into_body().bytes, body);
    Ok(())
}
