//! Runtime-local HTTP/3 resources. A background reactor keeps QUIC running
//! between capability calls. Stream handles preserve both directions so a
//! response can start before the upload has finished.
use super::{
    invalid, BodyReader, BodyWriter, ClientSession, Limits, Listener, Network, PendingResponse,
    Reply, ServerSession,
};
use http::{HeaderMap, HeaderName, HeaderValue, Request, Response};
use slime_io::NetGrant;
use std::{collections::HashMap, io, time::Duration};
use tokio::runtime::{Builder, Runtime};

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

/// Handles are never reused in a provider. An absent handle is stale.
pub struct Provider {
    items: HashMap<u64, Resource>,
    next: u64,
    network: Network,
    reactor: Runtime,
}

impl Provider {
    /// One reactor and one shared connection grant for the host.
    pub fn new(grant: NetGrant, deadline: Duration) -> io::Result<Self> {
        let limits = Limits::new(deadline, MAX_FIELDS, Limits::default().body)?;
        let reactor = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        Ok(Self {
            items: HashMap::new(),
            next: 1,
            network: Network::new(grant, limits),
            reactor,
        })
    }

    fn vacancy(&self) -> io::Result<()> {
        if self.items.len() >= MAX_HANDLES || self.next == u64::MAX {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "HTTP/3 handle limit",
            ));
        }
        Ok(())
    }
    fn insert(&mut self, item: Resource) -> u64 {
        let id = self.next;
        self.items.insert(id, item);
        self.next += 1;
        id
    }
    fn get(&mut self, id: u64) -> io::Result<&mut Resource> {
        self.items
            .get_mut(&id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "stale HTTP/3 handle"))
    }
    fn exchange(&mut self, id: u64) -> io::Result<&mut Exchange> {
        let Resource::Exchange(ex) = self.get(id)? else {
            return Err(wrong());
        };
        Ok(ex)
    }

    /// Start listening with a DER certificate and a DER private key.
    pub fn listen(&mut self, addr: &str, cert: Vec<u8>, key: Vec<u8>) -> io::Result<u64> {
        self.vacancy()?;
        if cert.len() > MAX_CREDENTIAL || key.len() > MAX_CREDENTIAL {
            return Err(invalid("credential too large"));
        }
        let addr = addr
            .parse()
            .map_err(|_| invalid("invalid listen address"))?;
        let listener = {
            let _guard = self.reactor.enter();
            self.network.listen(addr, &[cert], key)?
        };
        Ok(self.insert(Resource::Listener(Box::new(listener))))
    }
    /// Local address including a dynamically assigned port.
    pub fn address(&mut self, id: u64) -> io::Result<String> {
        let Resource::Listener(l) = self.get(id)? else {
            return Err(wrong());
        };
        Ok(l.local_addr()?.to_string())
    }
    /// Authenticate an incoming connection and obtain a server session.
    pub fn accept(&mut self, id: u64) -> io::Result<u64> {
        self.vacancy()?;
        let rt = self.reactor.handle().clone();
        let Resource::Listener(l) = self.get(id)? else {
            return Err(wrong());
        };
        let session = rt.block_on(l.accept())?;
        Ok(self.insert(Resource::Server(Box::new(session))))
    }
    /// Resolve and connect only through the host's grant. Never retry in cleartext.
    pub fn connect(&mut self, authority: &str, anchor: Vec<u8>) -> io::Result<u64> {
        self.vacancy()?;
        if anchor.len() > MAX_CREDENTIAL {
            return Err(invalid("trust anchor too large"));
        }
        let authority = authority
            .parse()
            .map_err(|_| invalid("invalid HTTP/3 authority"))?;
        let session = self
            .reactor
            .block_on(self.network.connect(authority, &[anchor]))?;
        Ok(self.insert(Resource::Client(session)))
    }

    /// Open a request against the authenticated authority, preserving repeated fields.
    pub fn open(&mut self, id: u64, method: &str, path: &str, headers: &[u8]) -> io::Result<u64> {
        self.vacancy()?;
        if !path.starts_with('/')
            || path.contains('#')
            || path.len() > MAX_FIELDS
            || method.len() > MAX_FIELDS
        {
            return Err(invalid("expected an origin-form HTTP/3 request"));
        }
        let rt = self.reactor.handle().clone();
        let Resource::Client(client) = self.get(id)? else {
            return Err(wrong());
        };
        let mut request = Request::builder()
            .method(method)
            .uri(format!("https://{}{path}", client.authority))
            .body(())
            .map_err(|_| invalid("invalid HTTP/3 request"))?;
        *request.headers_mut() = fields(headers, false)?;
        let (writer, response) = rt.block_on(client.open(request))?;
        Ok(self.insert(Resource::Exchange(Box::new(Exchange {
            writer: Some(writer),
            response: Some(response),
            ..Default::default()
        }))))
    }

    /// Accept one request from the connection, leaving its body unread.
    pub fn receive(&mut self, id: u64) -> io::Result<u64> {
        self.vacancy()?;
        let rt = self.reactor.handle().clone();
        let Resource::Server(server) = self.get(id)? else {
            return Err(wrong());
        };
        let (req, reply) = rt
            .block_on(server.open())?
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "connection drained"))?;
        let head = encode(
            format!("{} {}\0", req.method(), req.uri()).into_bytes(),
            req.headers(),
        );
        Ok(self.insert(Resource::Exchange(Box::new(Exchange {
            reader: Some(req.into_body()),
            head: Some(head),
            reply: Some(reply),
            ..Default::default()
        }))))
    }

    /// Start the server's response, retaining the request reader.
    pub fn respond(&mut self, id: u64, status: u16, headers: &[u8]) -> io::Result<()> {
        let rt = self.reactor.handle().clone();
        let ex = self.exchange(id)?;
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
        let ex = self.exchange(id)?;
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
        let reader = self.exchange(id)?.reader.as_mut().ok_or_else(wrong)?;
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
        let reader = self
            .exchange(id)?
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
        let writer = self.exchange(id)?.writer.as_mut().ok_or_else(wrong)?;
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
        self.get(id)?;
        self.items.remove(&id);
        Ok(())
    }
}
