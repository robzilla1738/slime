//! One-request loopback server for the external nghttp3 interop check.
//! Only the ephemeral public certificate leaves the server process.
#[cfg(not(target_arch = "wasm32"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use slime_net::secure_h3::{Limits, Server};
    use std::{io::Write, net::UdpSocket};
    let identity = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    let port = socket.local_addr()?.port();
    let cert = identity.cert.der().to_vec();
    let server = Server::new(
        socket,
        std::slice::from_ref(&cert),
        identity.signing_key.serialize_der(),
        Limits::default(),
    )?;
    println!("{port} {}", slime_net::base64_encode(&cert));
    std::io::stdout().flush()?;
    let mut session = server.accept().await?;
    let (request, reply) = session.request().await?.ok_or("expected a request")?;
    if request.uri().path() != "/echo" || request.method() != http::Method::POST {
        return Err("expected POST /echo".into());
    }
    let payload = request.into_body().bytes;
    reply
        .send(
            http::Response::builder()
                .header("content-length", payload.len())
                .body(payload)?,
        )
        .await?;
    // Retain the endpoint through the peer's graceful close.
    let _ = session.request().await;
    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn main() -> Result<(), &'static str> {
    Err("the loopback QUIC example requires native UDP sockets")
}
