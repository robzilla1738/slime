//! Authenticated HTTP/3 over QUIC for native hosts. The caller supplies bound
//! UDP sockets, resolved addresses and explicit trust anchors. No ambient DNS,
//! HTTP downgrade or use of the cleartext packet simulation in `quic`.
//!
//! Create and use endpoints inside a Tokio runtime with I/O and time enabled.
//! Reuse a client session for requests to the same HTTPS authority.

use bytes::{Buf, Bytes};
use http::{uri::Authority, HeaderMap, Request, Response};
use quinn::{
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    rustls, Endpoint,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::{
    io,
    net::{SocketAddr, UdpSocket},
    sync::Arc,
    time::Duration,
};
use tokio::time::{timeout, timeout_at, Instant};

fn invalid(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

fn expired(_: tokio::time::error::Elapsed) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "HTTP/3 deadline elapsed")
}

/// Time and application message budgets. The body cap applies across all DATA frames.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    duration: Duration,
    headers: usize,
    body: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            duration: Duration::from_secs(30),
            headers: 64 * 1024,
            body: 16 * 1024 * 1024,
        }
    }
}

impl Limits {
    /// Reject zero budgets and values outside QUIC's idle timeout or length domains.
    pub fn new(duration: Duration, headers: usize, body: usize) -> io::Result<Self> {
        if duration.as_millis() == 0
            || quinn::IdleTimeout::try_from(duration).is_err()
            || Instant::now().checked_add(duration).is_none()
            || headers == 0
            || headers as u64 >= 1 << 62
            || body == 0
            || body > isize::MAX as usize
        {
            return Err(invalid("invalid HTTP/3 budget"));
        }
        Ok(Self {
            duration,
            headers,
            body,
        })
    }

    fn transport(self) -> io::Result<Arc<quinn::TransportConfig>> {
        let mut config = quinn::TransportConfig::default();
        config.max_idle_timeout(Some(self.duration.try_into().map_err(io::Error::other)?));
        Ok(Arc::new(config))
    }
}

fn endpoint(socket: UdpSocket, config: Option<quinn::ServerConfig>) -> io::Result<Endpoint> {
    tokio::runtime::Handle::try_current().map_err(io::Error::other)?;
    socket.set_nonblocking(true)?;
    Endpoint::new(
        Default::default(),
        config,
        socket,
        Arc::new(quinn::TokioRuntime),
    )
}

/// A QUIC endpoint with a dedicated set of trusted DER certificates.
pub struct Client {
    endpoint: Endpoint,
    limits: Limits,
}

impl Client {
    /// Authenticate peers only with the given trust store. Empty stores are invalid.
    pub fn new(socket: UdpSocket, anchors: &[Vec<u8>], limits: Limits) -> io::Result<Self> {
        if anchors.is_empty() {
            return Err(invalid("missing trust anchors"));
        }
        let mut roots = rustls::RootCertStore::empty();
        for cert in anchors {
            roots
                .add(CertificateDer::from(cert.clone()))
                .map_err(io::Error::other)?;
        }
        let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let crypto = QuicClientConfig::try_from(tls).map_err(io::Error::other)?;
        let mut config = quinn::ClientConfig::new(Arc::new(crypto));
        config.transport_config(limits.transport()?);
        let mut endpoint = endpoint(socket, None)?;
        endpoint.set_default_client_config(config);
        Ok(Self { endpoint, limits })
    }

    /// Connect to an already resolved peer. Verify the authority host using TLS.
    pub async fn connect(
        &self,
        peer: SocketAddr,
        authority: Authority,
    ) -> io::Result<ClientSession> {
        if authority.as_str().contains('@') {
            return Err(invalid("unexpected userinfo"));
        }
        timeout(self.limits.duration, async {
            let host = authority
                .host()
                .trim_start_matches('[')
                .trim_end_matches(']');
            let conn = self
                .endpoint
                .connect(peer, host)
                .map_err(io::Error::other)?
                .await
                .map_err(io::Error::other)?;
            let (mut driver, sender) = h3::client::builder()
                .max_field_section_size(self.limits.headers as u64)
                .build(h3_quinn::Connection::new(conn))
                .await
                .map_err(io::Error::other)?;
            // The driver consumes SETTINGS and GOAWAY while streams are active.
            tokio::spawn(async move {
                driver.wait_idle().await;
            });
            Ok(ClientSession {
                sender,
                authority,
                limits: self.limits,
            })
        })
        .await
        .map_err(expired)?
    }
}

/// Clone a session to multiplex requests without another handshake.
#[derive(Clone)]
pub struct ClientSession {
    sender: h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>,
    authority: Authority,
    limits: Limits,
}

/// Body bytes and trailing header fields received after the last DATA frame.
#[derive(Debug)]
pub struct Body {
    /// Reassembled binary body.
    pub bytes: Bytes,
    /// Trailers, if present.
    pub trailers: Option<HeaderMap>,
}

fn push(body: &mut Vec<u8>, mut data: impl Buf, limit: usize) -> io::Result<()> {
    let len = data.remaining();
    if len > limit - body.len() {
        return Err(invalid("HTTP/3 body exceeds limit"));
    }
    body.try_reserve(len).map_err(io::Error::other)?;
    while data.has_remaining() {
        let chunk = data.chunk();
        body.extend_from_slice(chunk);
        data.advance(chunk.len());
    }
    Ok(())
}

fn validate_length(headers: &HeaderMap, size: usize, limit: usize) -> io::Result<()> {
    if size > limit {
        return Err(invalid("HTTP/3 body exceeds limit"));
    }
    for length in headers.get_all(http::header::CONTENT_LENGTH) {
        let len = length
            .to_str()
            .ok()
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<usize>().ok());
        if len != Some(size) {
            return Err(invalid("HTTP/3 content length mismatch"));
        }
    }
    Ok(())
}

impl ClientSession {
    /// Send a bounded binary request using a single deadline for all I/O.
    pub async fn request(&mut self, request: Request<Bytes>) -> io::Result<Response<Body>> {
        if request.uri().scheme_str() != Some("https")
            || request.uri().authority() != Some(&self.authority)
            || request.headers().contains_key(http::header::HOST)
        {
            return Err(invalid("HTTP/3 authority mismatch"));
        }
        validate_length(request.headers(), request.body().len(), self.limits.body)?;
        let head = request.method() == http::Method::HEAD;
        let (parts, data) = request.into_parts();
        timeout(self.limits.duration, async {
            let mut stream = self
                .sender
                .send_request(Request::from_parts(parts, ()))
                .await
                .map_err(io::Error::other)?;
            if !data.is_empty() {
                stream.send_data(data).await.map_err(io::Error::other)?;
            }
            stream.finish().await.map_err(io::Error::other)?;
            let mut response = stream.recv_response().await.map_err(io::Error::other)?;
            while response.status().is_informational() {
                response = stream.recv_response().await.map_err(io::Error::other)?;
            }
            let mut body = Vec::new();
            while let Some(chunk) = stream.recv_data().await.map_err(io::Error::other)? {
                push(&mut body, chunk, self.limits.body)?;
            }
            let trailers = stream.recv_trailers().await.map_err(io::Error::other)?;
            validate_response(&response, head, body.len(), self.limits.body)?;
            Ok(response.map(|_| Body {
                bytes: body.into(),
                trailers,
            }))
        })
        .await
        .map_err(expired)?
    }
}

fn validate_response<T>(
    response: &Response<T>,
    head: bool,
    size: usize,
    limit: usize,
) -> io::Result<()> {
    if head
        || response.status() == http::StatusCode::NOT_MODIFIED
        || response.status() == http::StatusCode::NO_CONTENT
    {
        if size != 0 {
            return Err(invalid("body forbidden on HTTP/3 response"));
        }
        return Ok(());
    }
    validate_length(response.headers(), size, limit)
}

/// An HTTP/3-only listener on a caller-provided UDP socket.
pub struct Server {
    endpoint: Endpoint,
    limits: Limits,
}

impl Server {
    /// Configure the server with a DER certificate chain and DER signing key.
    pub fn new(
        socket: UdpSocket,
        chain: &[Vec<u8>],
        key: Vec<u8>,
        limits: Limits,
    ) -> io::Result<Self> {
        if chain.is_empty() {
            return Err(invalid("missing server identity"));
        }
        let key = PrivateKeyDer::try_from(key).map_err(invalid)?;
        let certs = chain.iter().cloned().map(CertificateDer::from).collect();
        let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(io::Error::other)?;
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let crypto = QuicServerConfig::try_from(tls).map_err(io::Error::other)?;
        let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
        config.transport_config(limits.transport()?);
        Ok(Self {
            endpoint: endpoint(socket, Some(config))?,
            limits,
        })
    }

    /// Accept one TLS handshake and open the HTTP/3 control streams.
    pub async fn accept(&self) -> io::Result<ServerSession> {
        timeout(self.limits.duration, async {
            let incoming = self
                .endpoint
                .accept()
                .await
                .ok_or_else(|| invalid("listener closed"))?;
            let conn = incoming.await.map_err(io::Error::other)?;
            let connection = h3::server::builder()
                .max_field_section_size(self.limits.headers as u64)
                .build(h3_quinn::Connection::new(conn))
                .await
                .map_err(io::Error::other)?;
            Ok(ServerSession {
                connection,
                limits: self.limits,
            })
        })
        .await
        .map_err(expired)?
    }
}

/// The accepted peer. Keep polling requests while processing earlier replies.
pub struct ServerSession {
    connection: h3::server::Connection<h3_quinn::Connection, Bytes>,
    limits: Limits,
}

/// The response half of a single HTTP/3 request, with an absolute deadline.
pub struct Reply {
    stream: h3::server::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>,
    deadline: Instant,
    head: bool,
    limit: usize,
}

impl ServerSession {
    /// Accept a request, preserving trailers. None indicates a drained connection.
    pub async fn request(&mut self) -> io::Result<Option<(Request<Body>, Reply)>> {
        let deadline = Instant::now() + self.limits.duration;
        timeout_at(deadline, async {
            let Some(resolver) = self.connection.accept().await.map_err(io::Error::other)? else {
                return Ok(None);
            };
            let (request, mut stream) =
                resolver.resolve_request().await.map_err(io::Error::other)?;
            let mut body = Vec::new();
            while let Some(chunk) = stream.recv_data().await.map_err(io::Error::other)? {
                push(&mut body, chunk, self.limits.body)?;
            }
            let trailers = stream.recv_trailers().await.map_err(io::Error::other)?;
            validate_length(request.headers(), body.len(), self.limits.body)?;
            let head = request.method() == http::Method::HEAD;
            let reply = Reply {
                stream,
                deadline,
                head,
                limit: self.limits.body,
            };
            Ok(Some((
                request.map(|_| Body {
                    bytes: body.into(),
                    trailers,
                }),
                reply,
            )))
        })
        .await
        .map_err(expired)?
    }
}

impl Reply {
    /// Finish this stream with a bounded binary response.
    pub async fn send(mut self, response: Response<Bytes>) -> io::Result<()> {
        validate_response(&response, self.head, response.body().len(), self.limit)?;
        let (parts, body) = response.into_parts();
        timeout_at(self.deadline, async {
            self.stream
                .send_response(Response::from_parts(parts, ()))
                .await
                .map_err(io::Error::other)?;
            if !body.is_empty() {
                self.stream
                    .send_data(body)
                    .await
                    .map_err(io::Error::other)?;
            }
            self.stream.finish().await.map_err(io::Error::other)
        })
        .await
        .map_err(expired)?
    }
}
