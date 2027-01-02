//! Runtime-local HTTP/3 resources. A background reactor keeps QUIC running
//! between capability calls. Stream handles preserve both directions so a
//! response can start before the upload has finished.
use super::{
    deadline_from_timeout, invalid, parse_der_cert_sequence, BodyReader, BodyWriter, ClientSession,
    Limits, Listener, Network, PendingResponse, Reply, ServerSession, MAX_CERT_CHAIN_LEN,
};
use crate::admission::AdmissionBudget;
use http::{HeaderMap, HeaderName, HeaderValue, Request, Response};
use slime_io::NetGrant;
use std::sync::{Arc, Mutex};
use std::{collections::HashMap, io, time::Duration};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::{Mutex as ResourceLock, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

const MAX_HANDLES: usize = 1024;
const MAX_FIELDS: usize = 64 * 1024;
const MAX_CREDENTIAL: usize = 1024 * 1024;

// Preserve duplicate fields and non-UTF8 values. Neither field names nor
// field values can contain NUL, so this encoding is unambiguous.
fn fields(raw: &[u8], trailers: bool) -> io::Result<HeaderMap> {
    if raw.len() > MAX_FIELDS {
        return Err(invalid("HTTP/3 fields exceed budget"));
    }
    let mut map = HeaderMap::new();
    let mut rest = raw;
    while !rest.is_empty() {
        let (key, next) = part(rest)?;
        let (value, next) = part(next)?;
        rest = next;
        let name = HeaderName::from_bytes(key).map_err(|_| invalid("bad field name"))?;
        let value = HeaderValue::from_bytes(value).map_err(|_| invalid("bad field value"))?;
        match name.as_str() {
            "connection" | "proxy-connection" | "keep-alive" | "transfer-encoding" | "upgrade"
            | "host" => return Err(invalid("invalid HTTP/3 field")),
            "te" if !value.as_bytes().eq_ignore_ascii_case(b"trailers") => {
                return Err(invalid("invalid TE field"))
            }
            "content-length" | "te" if trailers => return Err(invalid("invalid trailer")),
            _ => {}
        }
        map.try_append(name, value)
            .map_err(|_| invalid("too many headers"))?;
    }
    Ok(map)
}

fn part(bytes: &[u8]) -> io::Result<(&[u8], &[u8])> {
    let i = bytes
        .iter()
        .position(|b| *b == 0)
        .ok_or_else(|| invalid("unterminated field"))?;
    Ok((&bytes[..i], &bytes[i + 1..]))
}

fn encode(mut out: Vec<u8>, fields: &HeaderMap) -> Vec<u8> {
    for (name, value) in fields {
        out.extend_from_slice(name.as_str().as_bytes());
        out.push(0);
        out.extend_from_slice(value.as_bytes());
        out.push(0);
    }
    out
}

#[derive(Default)]
struct Exchange {
    // H3 closes a connection when its last sender drops. A child exchange
    // may outlive the connection handle that created it.
    client: Option<ClientSession>,
    writer: Option<BodyWriter>,
    reader: Option<BodyReader>,
    reply: Option<Reply>,
    response: Option<PendingResponse>,
    head: Option<Vec<u8>>,
}

enum Resource {
    Listener(Box<Listener>),
    Client(ClientSession),
    Server(Box<ServerSession>),
    Exchange(Box<Exchange>),
}

fn wrong() -> io::Error {
    invalid("invalid HTTP/3 operation for this handle")
}

struct Entry {
    item: Arc<ResourceLock<Resource>>,
    _permit: OwnedSemaphorePermit,
}

struct Registry {
    items: HashMap<u64, Entry>,
    next: u64,
}

/// Clones share the connection budget, reactor and non-recycling handles.
/// An operation locks only its own resource while waiting for the network.
#[derive(Clone)]
pub struct Provider {
    registry: Arc<Mutex<Registry>>,
    slots: Arc<Semaphore>,
    network: Network,
    reactor: Arc<Runtime>,
}

impl Provider {
    /// Use the same transport error mapping across all host engines.
    pub fn error_kind(kind: io::ErrorKind) -> slime_io::IoErrorKind {
        use io::ErrorKind;
        use slime_io::IoErrorKind;
        match kind {
            ErrorKind::PermissionDenied => IoErrorKind::PermissionDenied,
            ErrorKind::NotFound => IoErrorKind::StaleHandle,
            ErrorKind::InvalidInput | ErrorKind::InvalidData => IoErrorKind::InvalidInput,
            ErrorKind::WouldBlock => IoErrorKind::WouldBlock,
            ErrorKind::ConnectionRefused => IoErrorKind::ConnectionRefused,
            ErrorKind::ConnectionReset => IoErrorKind::ConnectionReset,
            ErrorKind::TimedOut => IoErrorKind::TimedOut,
            ErrorKind::BrokenPipe => IoErrorKind::Closed,
            ErrorKind::UnexpectedEof => IoErrorKind::Eof,
            _ => IoErrorKind::Io,
        }
    }
    /// One reactor and one connection grant for the host.
    pub fn new(grant: NetGrant, deadline: Duration) -> io::Result<Self> {
        let cap = grant.max_connections;
        Self::with_budget(grant, deadline, AdmissionBudget::new(cap, cap))
    }

    /// One reactor sharing an [`AdmissionBudget`] across HTTP/3 and TCP transports.
    pub fn with_budget(
        grant: NetGrant,
        deadline: Duration,
        budget: AdmissionBudget,
    ) -> io::Result<Self> {
        let limits = Limits::new(deadline, MAX_FIELDS, Limits::default().body)?;
        let reactor = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        Ok(Self {
            registry: Arc::new(Mutex::new(Registry {
                items: HashMap::new(),
                next: 1,
            })),
            slots: Arc::new(Semaphore::new(MAX_HANDLES)),
            network: Network::with_budget(grant, limits, budget),
            reactor: Arc::new(reactor),
        })
    }

    /// Inspect the shared connection and worker admission budget.
    pub fn budget(&self) -> &AdmissionBudget {
        self.network.budget()
    }

    fn registry(&self) -> io::Result<std::sync::MutexGuard<'_, Registry>> {
        self.registry
            .lock()
            .map_err(|_| io::Error::other("HTTP/3 registry unavailable"))
    }

    fn reserve(&self) -> io::Result<OwnedSemaphorePermit> {
        self.slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "HTTP/3 handle limit"))
    }

    fn insert(&self, permit: OwnedSemaphorePermit, item: Resource) -> io::Result<u64> {
        let mut registry = self.registry()?;
        let id = registry.next;
        registry.next = id
            .checked_add(1)
            .ok_or_else(|| io::Error::other("HTTP/3 handle space exhausted"))?;
        registry.items.insert(
            id,
            Entry {
                item: Arc::new(ResourceLock::new(item)),
                _permit: permit,
            },
        );
        Ok(id)
    }

    fn get(&self, id: u64) -> io::Result<OwnedMutexGuard<Resource>> {
        let registry = self.registry()?;
        let entry = registry
            .items
            .get(&id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "stale HTTP/3 handle"))?;
        entry
            .item
            .clone()
            .try_lock_owned()
            .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "HTTP/3 handle busy"))
    }

    fn exchange(
        &self,
        id: u64,
    ) -> io::Result<tokio::sync::OwnedMappedMutexGuard<Resource, Exchange>> {
        OwnedMutexGuard::try_map(self.get(id)?, |r| match r {
            Resource::Exchange(ex) => Some(ex.as_mut()),
            _ => None,
        })
        .map_err(|_| wrong())
    }

    /// Start listening with a DER certificate or concatenated DER chain and private key.
    pub fn listen(&mut self, addr: &str, cert: Vec<u8>, key: Vec<u8>) -> io::Result<u64> {
        let permit = self.reserve()?;
        if cert.len() > MAX_CREDENTIAL || key.len() > MAX_CREDENTIAL {
            return Err(invalid("credential too large"));
        }
        let addr = addr
            .parse()
            .map_err(|_| invalid("invalid listen address"))?;
        self.network.check_listen(addr)?;
        let chain = parse_der_cert_sequence(&cert)?;
        let listener = {
            let _guard = self.reactor.enter();
            self.network.listen(addr, &chain, key)?
        };
        self.insert(permit, Resource::Listener(Box::new(listener)))
    }
    /// Start listening with an explicit leaf-first DER certificate chain and private key.
    pub fn listen_chain(
        &mut self,
        addr: &str,
        chain: Vec<Vec<u8>>,
        key: Vec<u8>,
    ) -> io::Result<u64> {
        let permit = self.reserve()?;
        let total = chain
            .iter()
            .try_fold(0usize, |acc, c| acc.checked_add(c.len()))
            .ok_or_else(|| invalid("credential too large"))?;
        if total > MAX_CREDENTIAL || key.len() > MAX_CREDENTIAL {
            return Err(invalid("credential too large"));
        }
        if chain.is_empty() || chain.len() > MAX_CERT_CHAIN_LEN {
            return Err(invalid("invalid certificate chain length"));
        }
        let addr = addr
            .parse()
            .map_err(|_| invalid("invalid listen address"))?;
        self.network.check_listen(addr)?;
        let listener = {
            let _guard = self.reactor.enter();
            self.network.listen(addr, &chain, key)?
        };
        self.insert(permit, Resource::Listener(Box::new(listener)))
    }
    /// Local address including a dynamically assigned port.
    pub fn address(&mut self, id: u64) -> io::Result<String> {
        let Resource::Listener(l) = &mut *self.get(id)? else {
            return Err(wrong());
        };
        Ok(l.local_addr()?.to_string())
    }
    /// Authenticate an incoming connection and obtain a server session.
    pub fn accept(&mut self, id: u64) -> io::Result<u64> {
        let permit = self.reserve()?;
        let rt = self.reactor.handle().clone();
        let Resource::Listener(l) = &mut *self.get(id)? else {
            return Err(wrong());
        };
        let session = rt.block_on(l.accept())?;
        self.insert(permit, Resource::Server(Box::new(session)))
    }
    /// Resolve and connect only through the host's grant using one or more concatenated DER anchors.
    pub fn connect(&mut self, authority: &str, anchor: Vec<u8>) -> io::Result<u64> {
        let permit = self.reserve()?;
        if anchor.len() > MAX_CREDENTIAL {
            return Err(invalid("trust anchor too large"));
        }
        let authority = authority
            .parse()
            .map_err(|_| invalid("invalid HTTP/3 authority"))?;
        self.network.check_connect_authority(&authority)?;
        let anchors = parse_der_cert_sequence(&anchor)?;
        let session = self
            .reactor
            .block_on(self.network.connect(authority, &anchors))?;
        self.insert(permit, Resource::Client(session))
    }
    /// Resolve and connect only through the host's grant using explicit DER trust anchors.
    pub fn connect_anchors(&mut self, authority: &str, anchors: Vec<Vec<u8>>) -> io::Result<u64> {
        let permit = self.reserve()?;
        let total = anchors
            .iter()
            .try_fold(0usize, |acc, c| acc.checked_add(c.len()))
            .ok_or_else(|| invalid("trust anchor too large"))?;
        if total > MAX_CREDENTIAL {
            return Err(invalid("trust anchor too large"));
        }
        if anchors.is_empty() || anchors.len() > MAX_CERT_CHAIN_LEN {
            return Err(invalid("invalid trust anchor count"));
        }
        let authority = authority
            .parse()
            .map_err(|_| invalid("invalid HTTP/3 authority"))?;
        self.network.check_connect_authority(&authority)?;
        let session = self
            .reactor
            .block_on(self.network.connect(authority, &anchors))?;
        self.insert(permit, Resource::Client(session))
    }

    /// Open a request with an explicit stream timeout, preserving repeated fields.
    pub fn open_with_deadline(
        &mut self,
        id: u64,
        method: &str,
        path: &str,
        headers: &[u8],
        timeout: Duration,
    ) -> io::Result<u64> {
        let permit = self.reserve()?;
        let deadline = deadline_from_timeout(timeout)?;
        if !path.starts_with('/')
            || path.contains('#')
            || path.len() > MAX_FIELDS
            || method.len() > MAX_FIELDS
        {
            return Err(invalid("expected an origin-form HTTP/3 request"));
        }
        let rt = self.reactor.handle().clone();
        let Resource::Client(client) = &mut *self.get(id)? else {
            return Err(wrong());
        };
        let mut request = Request::builder()
            .method(method)
            .uri(format!("https://{}{path}", client.authority))
            .body(())
            .map_err(|_| invalid("invalid HTTP/3 request"))?;
        *request.headers_mut() = fields(headers, false)?;
        let (writer, response) = rt.block_on(client.open_with_deadline(request, deadline))?;
        self.insert(
            permit,
            Resource::Exchange(Box::new(Exchange {
                client: Some(client.clone()),
                writer: Some(writer),
                response: Some(response),
                ..Default::default()
            })),
        )
    }

    /// Open a request against the authenticated authority, preserving repeated fields.
    pub fn open(&mut self, id: u64, method: &str, path: &str, headers: &[u8]) -> io::Result<u64> {
        self.open_with_deadline(id, method, path, headers, self.network.limits().duration())
    }

    /// Accept one request with an explicit stream timeout, leaving its body unread.
    pub fn receive_with_deadline(&mut self, id: u64, timeout: Duration) -> io::Result<u64> {
        let permit = self.reserve()?;
        let deadline = deadline_from_timeout(timeout)?;
        let rt = self.reactor.handle().clone();
        let Resource::Server(server) = &mut *self.get(id)? else {
            return Err(wrong());
        };
        let (req, reply) = rt
            .block_on(server.open_with_deadline(deadline))?
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "connection drained"))?;
        let head = encode(
            format!("{} {}\0", req.method(), req.uri()).into_bytes(),
            req.headers(),
        );
        self.insert(
            permit,
            Resource::Exchange(Box::new(Exchange {
                reader: Some(req.into_body()),
                head: Some(head),
                reply: Some(reply),
                ..Default::default()
            })),
        )
    }

    /// Accept one request from the connection, leaving its body unread.
    pub fn receive(&mut self, id: u64) -> io::Result<u64> {
        self.receive_with_deadline(id, self.network.limits().duration())
    }

    /// Start the server's response, retaining the request reader.
    pub fn respond(&mut self, id: u64, status: u16, headers: &[u8]) -> io::Result<()> {
        let rt = self.reactor.handle().clone();
        let mut ex = self.exchange(id)?;
        if !(200..=599).contains(&status) {
            return Err(invalid("expected final HTTP status"));
        }
        let mut resp = Response::builder()
            .status(status)
            .body(())
            .map_err(|_| invalid("invalid status"))?;
        *resp.headers_mut() = fields(headers, false)?;
        let reply = ex.reply.take().ok_or_else(wrong)?;
        ex.writer = Some(rt.block_on(reply.start(resp))?);
        Ok(())
    }

    /// Wait for final response headers. The request upload can remain open.
    pub fn response(&mut self, id: u64) -> io::Result<()> {
        let rt = self.reactor.handle().clone();
        let mut ex = self.exchange(id)?;
        let pending = ex.response.take().ok_or_else(wrong)?;
        let resp = rt.block_on(pending.receive())?;
        ex.head = Some(encode(
            format!("{}\0", resp.status().as_u16()).into_bytes(),
            resp.headers(),
        ));
        ex.reader = Some(resp.into_body());
        Ok(())
    }

    /// Request line or response status, NUL, then NUL-terminated name/value pairs.
    pub fn head(&mut self, id: u64) -> io::Result<Vec<u8>> {
        self.exchange(id)?.head.clone().ok_or_else(wrong)
    }

    /// None only signals a verified end. Empty DATA frames do not signal EOF.
    pub fn read(&mut self, id: u64) -> io::Result<Option<Vec<u8>>> {
        let rt = self.reactor.handle().clone();
        let mut ex = self.exchange(id)?;
        let reader = ex.reader.as_mut().ok_or_else(wrong)?;
        loop {
            match rt.block_on(reader.chunk())? {
                None => return Ok(None),
                Some(bytes) if !bytes.is_empty() => return Ok(Some(bytes.to_vec())),
                _ => {}
            }
        }
    }

    /// Read trailers only after verified end-of-stream.
    pub fn trailers(&mut self, id: u64) -> io::Result<Vec<u8>> {
        let ex = self.exchange(id)?;
        let reader = ex
            .reader
            .as_ref()
            .filter(|r| r.finished)
            .ok_or_else(wrong)?;
        Ok(reader
            .trailers()
            .map_or_else(Vec::new, |h| encode(Vec::new(), h)))
    }
    /// Write a chunk against the remaining message budget.
    pub fn write(&mut self, id: u64, bytes: Vec<u8>) -> io::Result<()> {
        let rt = self.reactor.handle().clone();
        let mut ex = self.exchange(id)?;
        let writer = ex.writer.as_mut().ok_or_else(wrong)?;
        rt.block_on(writer.write(bytes.into()))
    }
    /// End this direction with optional trailers.
    pub fn finish(&mut self, id: u64, trailers: &[u8]) -> io::Result<()> {
        let rt = self.reactor.handle().clone();
        let fields = if trailers.is_empty() {
            None
        } else {
            Some(fields(trailers, true)?)
        };
        let writer = self.exchange(id)?.writer.take().ok_or_else(wrong)?;
        rt.block_on(writer.finish(fields))
    }
    /// Retire this handle. Other directions retain their original grant leases.
    pub fn close(&mut self, id: u64) -> io::Result<()> {
        let resource = self.get(id)?;
        self.registry()?.items.remove(&id);
        let client = match &*resource {
            Resource::Client(client) => Some(client),
            Resource::Exchange(ex) => ex.client.as_ref(),
            _ => None,
        };
        let drain = client.map(|c| (c.endpoint.clone(), c.limits.duration));
        drop(resource);
        // The last sender queues CONNECTION_CLOSE. Keep its endpoint alive
        // until the reactor transmits that close, even if main exits next.
        if let Some((endpoint, duration)) = drain {
            if let Some(endpoint) = Arc::into_inner(endpoint) {
                self.reactor.block_on(async {
                    tokio::time::timeout(duration, endpoint.wait_idle())
                        .await
                        .map_err(super::expired)
                })?;
            }
        }
        Ok(())
    }
}
