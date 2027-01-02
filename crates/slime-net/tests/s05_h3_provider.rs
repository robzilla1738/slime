//! Verify the synchronous capability adapter against real loopback QUIC.
#![cfg(all(feature = "secure-h3", not(target_arch = "wasm32")))]
use slime_io::NetGrant;
use slime_net::secure_h3::Provider;
use std::{io, time::Duration};

fn local() -> io::Result<Provider> {
    Provider::new(NetGrant::loopback(8), Duration::from_secs(5))
}

#[test]
fn explicit_trust_and_grant() -> io::Result<()> {
    let mut host = Provider::new(
        NetGrant::parse("connect:localhost:443", 2).expect("grant"),
        Duration::from_secs(1),
    )?;
    assert_eq!(
        host.listen("127.0.0.1:0", vec![], vec![])
            .expect_err("denied")
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        host.connect("127.0.0.1", vec![])
            .expect_err("denied")
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(Provider::new(NetGrant::loopback(1), Duration::ZERO).is_err());
    Ok(())
}

#[test]
fn two_exchanges_over_one_connection() -> io::Result<()> {
    let identity =
        rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).expect("test certificate");
    let cert = identity.cert.der().to_vec();
    let mut server = local()?;
    let listener = server.listen(
        "127.0.0.1:0",
        cert.clone(),
        identity.signing_key.serialize_der(),
    )?;
    let addr = server.address(listener)?;
    let peer = std::thread::spawn(move || -> io::Result<()> {
        let conn = server.accept(listener)?;
        for _ in 0..2 {
            let req = server.receive(conn)?;
            assert!(server.head(req)?.starts_with(b"POST https://127.0.0.1:"));
            let mut bytes = Vec::new();
            while let Some(chunk) = server.read(req)? {
                bytes.extend(chunk);
            }
            assert_eq!(bytes, [0, 1, 255]);
            assert_eq!(server.trailers(req)?, b"x-done\0yes\0");
            server.respond(req, 201, b"x-tag\0a\0x-tag\0b\0")?;
            server.write(req, vec![255, 0])?;
            server.finish(req, b"")?;
            server.close(req)?;
        }
        // Keep driving the connection until the client closes it.
        let _ = server.receive(conn);
        Ok(())
    });
    let mut client = local()?;
    let conn = client.connect(&addr, cert)?;
    assert!(client.open(conn, "POST", "/a", b"bad\0x\ny\0").is_err());
    for _ in 0..2 {
        let req = client.open(conn, "POST", "/a?x=1", b"content-length\x003\0")?;
        assert!(client.read(req).is_err());
        client.write(req, vec![0, 1])?;
        client.write(req, vec![255])?;
        client.finish(req, b"x-done\0yes\0")?;
        client.response(req)?;
        assert_eq!(client.head(req)?, b"201\0x-tag\0a\0x-tag\0b\0");
        assert!(client.trailers(req).is_err());
        let mut bytes = Vec::new();
        while let Some(chunk) = client.read(req)? {
            bytes.extend(chunk);
        }
        assert_eq!(bytes, [255, 0]);
        assert!(client.trailers(req)?.is_empty());
        client.close(req)?;
        assert!(client.head(req).is_err());
        assert!(client.close(req).is_err());
    }
    client.close(conn)?;
    peer.join().expect("server")?;
    Ok(())
}
