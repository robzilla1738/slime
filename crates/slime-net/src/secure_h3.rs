//! Authenticated HTTP/3 over QUIC for native hosts. The caller supplies bound
//! UDP sockets, resolved addresses and explicit trust anchors. No ambient DNS,
//! HTTP downgrade or use of the cleartext packet simulation in `quic`.
//!
//! Create and use endpoints inside a Tokio runtime with I/O and time enabled.
//! Reuse a client session for requests to the same HTTPS authority.

mod grant;
mod provider;
pub use provider::Provider;
use grant::Lease;
pub use grant::{Listener, Network};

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

/// Default bounded timeout for HTTP/3 handshakes, streams, and idle connections.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum certificates permitted in one TLS chain or trust-anchor bundle.
pub const MAX_CERT_CHAIN_LEN: usize = 16;

fn invalid(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

fn expired(_: tokio::time::error::Elapsed) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "HTTP/3 deadline elapsed")
}

pub(crate) fn validate_timeout(duration: Duration) -> io::Result<Duration> {
    if duration.as_millis() == 0
        || quinn::IdleTimeout::try_from(duration).is_err()
        || Instant::now().checked_add(duration).is_none()
    {
        return Err(invalid("invalid HTTP/3 deadline"));
    }
    Ok(duration)
}

pub(crate) fn deadline_from_timeout(duration: Duration) -> io::Result<Instant> {
    let valid = validate_timeout(duration)?;
    Instant::now()
        .checked_add(valid)
        .ok_or_else(|| invalid("invalid HTTP/3 deadline"))
}

/// Split one or more concatenated X.509 DER `SEQUENCE` certificates strictly.
pub fn parse_der_cert_sequence(bytes: &[u8]) -> io::Result<Vec<Vec<u8>>> {
    if bytes.is_empty() {
        return Err(invalid("empty DER certificate data"));
    }
    let mut certs = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        if certs.len() >= MAX_CERT_CHAIN_LEN {
            return Err(invalid("certificate chain exceeds maximum length"));
        }
        if bytes[pos] != 0x30 || pos + 1 >= bytes.len() {
            return Err(invalid("invalid DER certificate tag"));
        }
        let b1 = bytes[pos + 1];
        let (hdr_len, body_len) = if b1 < 0x80 {
            (2usize, usize::from(b1))
        } else {
            let count = usize::from(b1 & 0x7f);
            if count == 0 || count > 4 || pos + 2 + count > bytes.len() {
                return Err(invalid("invalid DER certificate length"));
            }
            let len_bytes = &bytes[pos + 2..pos + 2 + count];
            if len_bytes[0] == 0 {
                return Err(invalid("non-minimal DER certificate length"));
            }
            let mut len = 0usize;
            for &b in len_bytes {
                len = (len << 8) | usize::from(b);
            }
            if count == 1 && len < 0x80 {
                return Err(invalid("non-minimal DER certificate length"));
            }
            (2 + count, len)
        };
        let end = pos
            .checked_add(hdr_len)
            .and_then(|s| s.checked_add(body_len))
            .filter(|&end| end <= bytes.len())
            .ok_or_else(|| invalid("truncated DER certificate"))?;
        certs.push(bytes[pos..end].to_vec());
        pos = end;
    }
    Ok(certs)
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
            duration: DEFAULT_TIMEOUT,
            headers: 64 * 1024,
            body: 16 * 1024 * 1024,
        }
    }
}

impl Limits {
    /// Reject zero budgets and values outside QUIC's idle timeout or length domains.
    pub fn new(duration: Duration, headers: usize, body: usize) -> io::Result<Self> {
        if validate_timeout(duration).is_err()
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

    /// Configured default timeout for handshakes, streams, and idle connections.
    pub fn duration(self) -> Duration {
        self.duration
    }

    /// Maximum HTTP/3 field section size in bytes.
    pub fn headers(self) -> usize {
        self.headers
    }

    /// Maximum HTTP/3 application body size in bytes.
    pub fn body(self) -> usize {
        self.body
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
        if anchors.len() > MAX_CERT_CHAIN_LEN {
            return Err(invalid("too many trust anchors"));
        }
        let mut roots = rustls::RootCertStore::empty();
        for cert in anchors {
            if cert.is_empty() {
                return Err(invalid("empty trust anchor"));
            }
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
                endpoint: Arc::new(self.endpoint.clone()),
                lease: None,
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
    endpoint: Arc<Endpoint>,
    lease: Lease,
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

/// The two HTTP/3 directions have distinct stream types, but share
/// application limits, exact Content-Length validation and error handling.
enum Input {
    Client(h3::client::RequestStream<h3_quinn::RecvStream, Bytes>),
    Server(h3::server::RequestStream<h3_quinn::RecvStream, Bytes>),
}

enum Output {
    Client(h3::client::RequestStream<h3_quinn::SendStream<Bytes>, Bytes>),
    Server(h3::server::RequestStream<h3_quinn::SendStream<Bytes>, Bytes>),
}

struct Budget {
    remaining: usize,
    exact: bool,
}

impl Budget {
    fn new(headers: &HeaderMap, limit: usize, no_body: bool) -> io::Result<Self> {
        let mut expected = None;
        for value in headers.get_all(http::header::CONTENT_LENGTH) {
            let n = value
                .to_str()
                .ok()
                .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or_else(|| invalid("invalid HTTP/3 content length"))?;
            if expected.replace(n).is_some_and(|prev| prev != n) {
                return Err(invalid("inconsistent HTTP/3 content length"));
            }
        }
        if no_body {
            expected = Some(0);
        }
        if expected.is_some_and(|n| n > limit) {
            return Err(invalid("HTTP/3 body exceeds limit"));
        }
        Ok(Self {
            remaining: expected.unwrap_or(limit),
            exact: expected.is_some(),
        })
    }

    fn debit(&mut self, n: usize) -> io::Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(n)
            .ok_or_else(|| invalid("HTTP/3 body exceeds limit"))?;
        Ok(())
    }

    fn finish(&self) -> io::Result<()> {
        if self.exact && self.remaining != 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "short HTTP/3 body",
            ));
        }
        Ok(())
    }

    fn check(mut self, size: usize) -> io::Result<()> {
        self.debit(size)?;
        self.finish()
    }
}

async fn before<T>(
    deadline: Instant,
    action: impl std::future::Future<Output = io::Result<T>>,
) -> io::Result<T> {
    if deadline <= Instant::now() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "HTTP/3 deadline elapsed",
        ));
    }
    timeout_at(deadline, action).await.map_err(expired)?
}

/// A backpressured body. A read error invalidates this stream, never converts to EOF.
pub struct BodyReader {
    _lease: Lease,
    stream: Option<Input>,
    budget: Budget,
    deadline: Instant,
    finished: bool,
    trailers: Option<HeaderMap>,
}

impl BodyReader {
    fn new(stream: Input, budget: Budget, deadline: Instant, lease: Lease) -> Self {
        Self {
            _lease: lease,
            stream: Some(stream),
            budget,
            deadline,
            finished: false,
            trailers: None,
        }
    }

    /// Read a DATA fragment. None means all body bytes and trailers were validated.
    pub async fn chunk(&mut self) -> io::Result<Option<Bytes>> {
        if self.finished {
            return Ok(None);
        }
        let mut stream = self
            .stream
            .take()
            .ok_or_else(|| invalid("closed HTTP/3 reader"))?;
        before(self.deadline, async {
            let chunk = match &mut stream {
                Input::Client(s) => s
                    .recv_data()
                    .await
                    .map_err(io::Error::other)?
                    .map(|mut b| b.copy_to_bytes(b.remaining())),
                Input::Server(s) => s
                    .recv_data()
                    .await
                    .map_err(io::Error::other)?
                    .map(|mut b| b.copy_to_bytes(b.remaining())),
            };
            if let Some(bytes) = &chunk {
                self.budget.debit(bytes.len())?;
                self.stream = Some(stream);
            } else {
                self.budget.finish()?;
                self.trailers = match &mut stream {
                    Input::Client(s) => s.recv_trailers().await,
                    Input::Server(s) => s.recv_trailers().await,
                }
                .map_err(io::Error::other)?;
                self.finished = true;
            }
            Ok(chunk)
        })
        .await
    }

    /// Trailers are available after reaching a successful end of stream.
    pub fn trailers(&self) -> Option<&HeaderMap> {
        self.trailers.as_ref()
    }

    /// Collect the remaining body within the original application budget.
    pub async fn collect(mut self) -> io::Result<Body> {
        let mut bytes = Vec::new();
        while let Some(chunk) = self.chunk().await? {
            bytes.try_reserve(chunk.len()).map_err(io::Error::other)?;
            bytes.extend_from_slice(&chunk);
        }
        Ok(Body {
            bytes: bytes.into(),
            trailers: self.trailers,
        })
    }
}

/// Send body chunks under QUIC flow control. Call finish to commit end of stream.
pub struct BodyWriter {
    _lease: Lease,
    stream: Option<Output>,
    budget: Budget,
    deadline: Instant,
}

impl BodyWriter {
    /// Send a single fragment. Any failure closes the writer.
    pub async fn write(&mut self, bytes: Bytes) -> io::Result<()> {
        let mut stream = self
            .stream
            .take()
            .ok_or_else(|| invalid("closed HTTP/3 writer"))?;
        self.budget.debit(bytes.len())?;
        before(self.deadline, async {
            if !bytes.is_empty() {
                match &mut stream {
                    Output::Client(s) => s.send_data(bytes).await,
                    Output::Server(s) => s.send_data(bytes).await,
                }
                .map_err(io::Error::other)?;
            }
            Ok(())
        })
        .await?;
        self.stream = Some(stream);
        Ok(())
    }

    /// Validate the final length and send optional trailing header fields.
    pub async fn finish(self, trailers: Option<HeaderMap>) -> io::Result<()> {
        let mut stream = self.stream.ok_or_else(|| invalid("closed HTTP/3 writer"))?;
        self.budget.finish()?;
        before(self.deadline, async {
            if let Some(fields) = trailers {
                match &mut stream {
                    Output::Client(s) => s.send_trailers(fields).await,
                    Output::Server(s) => s.send_trailers(fields).await,
                }
                .map_err(io::Error::other)?;
            }
            match &mut stream {
                Output::Client(s) => s.finish().await,
                Output::Server(s) => s.finish().await,
            }
            .map_err(io::Error::other)
        })
        .await
    }
}

fn response_budget<T>(r: &Response<T>, head: bool, limit: usize) -> io::Result<Budget> {
    let no_body = head || matches!(r.status().as_u16(), 204 | 205 | 304);
    Budget::new(r.headers(), limit, no_body)
}

/// A pending response may be read while the request is still uploading.
pub struct PendingResponse {
    lease: Lease,
    stream: h3::client::RequestStream<h3_quinn::RecvStream, Bytes>,
    deadline: Instant,
    head: bool,
    limit: usize,
}

impl PendingResponse {
    /// Receive the final response headers and stream its body.
    pub async fn receive(mut self) -> io::Result<Response<BodyReader>> {
        before(self.deadline, async {
            let mut response = self
                .stream
                .recv_response()
                .await
                .map_err(io::Error::other)?;
            while response.status().is_informational() {
                response = self
                    .stream
                    .recv_response()
                    .await
                    .map_err(io::Error::other)?;
            }
            let budget = response_budget(&response, self.head, self.limit)?;
            Ok(response.map(|_| {
                BodyReader::new(
                    Input::Client(self.stream),
                    budget,
                    self.deadline,
                    self.lease,
                )
            }))
        })
        .await
    }
}

impl ClientSession {
    /// Send request headers with an explicit absolute deadline shared across both directions.
    pub async fn open_with_deadline(
        &mut self,
        request: Request<()>,
        deadline: Instant,
    ) -> io::Result<(BodyWriter, PendingResponse)> {
        if request.uri().scheme_str() != Some("https")
            || request.uri().authority() != Some(&self.authority)
            || request.headers().contains_key(http::header::HOST)
        {
            return Err(invalid("HTTP/3 authority mismatch"));
        }
        let budget = Budget::new(request.headers(), self.limits.body, false)?;
        let head = request.method() == http::Method::HEAD;
        let stream = before(deadline, async {
            self.sender
                .send_request(request)
                .await
                .map_err(io::Error::other)
        })
        .await?;
        let (tx, rx) = stream.split();
        Ok((
            BodyWriter {
                _lease: self.lease.clone(),
                stream: Some(Output::Client(tx)),
                budget,
                deadline,
            },
            PendingResponse {
                lease: self.lease.clone(),
                stream: rx,
                deadline,
                head,
                limit: self.limits.body,
            },
        ))
    }

    /// Send request headers and split the stream for concurrent upload and download.
    pub async fn open(
        &mut self,
        request: Request<()>,
    ) -> io::Result<(BodyWriter, PendingResponse)> {
        let deadline = deadline_from_timeout(self.limits.duration)?;
        self.open_with_deadline(request, deadline).await
    }

    /// Bounded binary message exchange governed by an explicit absolute deadline.
    pub async fn request_with_deadline(
        &mut self,
        request: Request<Bytes>,
        deadline: Instant,
    ) -> io::Result<Response<Body>> {
        Budget::new(request.headers(), self.limits.body, false)?.check(request.body().len())?;
        let (parts, data) = request.into_parts();
        let (mut writer, pending) = self
            .open_with_deadline(Request::from_parts(parts, ()), deadline)
            .await?;
        let send = async {
            writer.write(data).await?;
            writer.finish(None).await
        };
        let receive = async {
            let (parts, body) = pending.receive().await?.into_parts();
            Ok(Response::from_parts(parts, body.collect().await?))
        };
        let ((), response) = tokio::try_join!(send, receive)?;
        Ok(response)
    }

    /// Convenience API for bounded binary messages, with one deadline for both directions.
    pub async fn request(&mut self, request: Request<Bytes>) -> io::Result<Response<Body>> {
        let deadline = deadline_from_timeout(self.limits.duration)?;
        self.request_with_deadline(request, deadline).await
    }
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
        if chain.len() > MAX_CERT_CHAIN_LEN {
            return Err(invalid("certificate chain exceeds maximum length"));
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
                lease: None,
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
    lease: Lease,
    connection: h3::server::Connection<h3_quinn::Connection, Bytes>,
    limits: Limits,
}

/// The response half of a single HTTP/3 request, with an absolute deadline.
pub struct Reply {
    lease: Lease,
    stream: h3::server::RequestStream<h3_quinn::SendStream<Bytes>, Bytes>,
    deadline: Instant,
    head: bool,
    limit: usize,
}

impl ServerSession {
    /// Accept a request governed by an explicit absolute deadline.
    pub async fn open_with_deadline(
        &mut self,
        deadline: Instant,
    ) -> io::Result<Option<(Request<BodyReader>, Reply)>> {
        before(deadline, async {
            let Some(resolver) = self.connection.accept().await.map_err(io::Error::other)? else {
                return Ok(None);
            };
            let (request, stream) = resolver.resolve_request().await.map_err(io::Error::other)?;
            let (tx, rx) = stream.split();
            let budget = Budget::new(request.headers(), self.limits.body, false)?;
            let head = request.method() == http::Method::HEAD;
            let reply = Reply {
                lease: self.lease.clone(),
                stream: tx,
                deadline,
                head,
                limit: self.limits.body,
            };
            Ok(Some((
                request.map(|_| {
                    BodyReader::new(Input::Server(rx), budget, deadline, self.lease.clone())
                }),
                reply,
            )))
        })
        .await
    }

    /// Accept a request without waiting for its body. None indicates a drained connection.
    pub async fn open(&mut self) -> io::Result<Option<(Request<BodyReader>, Reply)>> {
        let deadline = deadline_from_timeout(self.limits.duration)?;
        self.open_with_deadline(deadline).await
    }

    /// Accept and collect one bounded message and any trailers.
    pub async fn request(&mut self) -> io::Result<Option<(Request<Body>, Reply)>> {
        let Some((request, reply)) = self.open().await? else {
            return Ok(None);
        };
        let (parts, reader) = request.into_parts();
        Ok(Some((
            Request::from_parts(parts, reader.collect().await?),
            reply,
        )))
    }
}

impl Reply {
    /// Send final headers and begin writing the response.
    pub async fn start(mut self, response: Response<()>) -> io::Result<BodyWriter> {
        if response.status().is_informational() {
            return Err(invalid("expected final HTTP/3 status"));
        }
        let budget = response_budget(&response, self.head, self.limit)?;
        before(self.deadline, async {
            self.stream
                .send_response(response)
                .await
                .map_err(io::Error::other)
        })
        .await?;
        Ok(BodyWriter {
            _lease: self.lease,
            stream: Some(Output::Server(self.stream)),
            budget,
            deadline: self.deadline,
        })
    }

    /// Send a complete binary response.
    pub async fn send(self, response: Response<Bytes>) -> io::Result<()> {
        response_budget(&response, self.head, self.limit)?.check(response.body().len())?;
        let (parts, body) = response.into_parts();
        let mut writer = self.start(Response::from_parts(parts, ())).await?;
        writer.write(body).await?;
        writer.finish(None).await
    }
}
