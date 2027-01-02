//! Only this layer chooses addresses and binds sockets for Slime callers.
//! Raw endpoints remain available to native embedders with their own policy.
use super::{invalid, Client, ClientSession, Limits, Server, ServerSession};
use crate::admission::{AdmissionBudget, ConnectionLease, TransportKind};
use http::uri::Authority;
use slime_io::{is_forbidden_resolved_ip, normalize_hostname, parse_host_ip_literal, NetGrant};
use std::{
    io,
    net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket},
    sync::Arc,
};
use tokio::time::timeout;

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "HTTP/3 denied by Net grant",
    )
}

pub(super) type Lease = Option<Arc<ConnectionLease>>;

enum ConnectTarget {
    Ip(SocketAddr),
    Host { name: String, port: u16 },
}

/// One HTTP/3 provider per granted runtime. Its clones share a single
/// admission limit (optionally shared with TCP transports), including
/// in-flight handshakes, DNS workers, and pending accepts.
#[derive(Clone)]
pub struct Network {
    grant: Arc<NetGrant>,
    limits: Limits,
    budget: AdmissionBudget,
}

impl Network {
    /// Retain an immutable snapshot of the granted addresses and limits.
    pub fn new(grant: NetGrant, limits: Limits) -> Self {
        let cap = grant.max_connections;
        Self::with_budget(grant, limits, AdmissionBudget::new(cap, cap))
    }

    /// Share an [`AdmissionBudget`] across HTTP/3 (UDP) and TCP transports.
    /// Reservations remain capped by `grant.max_connections` so a larger
    /// shared budget can never widen this network grant.
    pub fn with_budget(grant: NetGrant, limits: Limits, budget: AdmissionBudget) -> Self {
        Self {
            grant: Arc::new(grant),
            limits,
            budget,
        }
    }

    /// Inspect the shared connection and worker admission budget.
    pub fn budget(&self) -> &AdmissionBudget {
        &self.budget
    }

    pub(super) fn limits(&self) -> Limits {
        self.limits
    }

    fn reserve(&self) -> io::Result<Arc<ConnectionLease>> {
        self.budget
            .try_reserve_connection_capped(TransportKind::Udp, self.grant.max_connections)
            .map(Arc::new)
    }

    pub(super) fn check_listen(&self, addr: SocketAddr) -> io::Result<()> {
        self.grant.check_listen_std(addr).map_err(|_| denied())
    }

    pub(super) fn check_connect_authority(&self, authority: &Authority) -> io::Result<()> {
        self.authorize_connect(authority).map(|_| ())
    }

    fn authorize_connect(&self, authority: &Authority) -> io::Result<ConnectTarget> {
        if authority.as_str().contains('@') {
            return Err(invalid("unexpected userinfo"));
        }
        let host = authority.host();
        let port = match &authority.as_str()[host.len()..] {
            "" => 443,
            suffix => suffix
                .strip_prefix(':')
                .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<u16>().ok())
                .filter(|p| *p != 0)
                .ok_or_else(|| invalid("invalid HTTPS port"))?,
        };
        if let Some(ip) = parse_host_ip_literal(host) {
            let peer = SocketAddr::new(ip, port);
            self.grant.check_connect_std(peer).map_err(|_| denied())?;
            Ok(ConnectTarget::Ip(peer))
        } else {
            let name = normalize_hostname(host).map_err(|_| invalid("invalid HTTPS host"))?;
            if !self.grant.allow_dns {
                return Err(denied());
            }
            self.grant
                .check_connect_host(&name, port)
                .map_err(|_| denied())?;
            Ok(ConnectTarget::Host { name, port })
        }
    }

    /// The peer address is never supplied separately by the program.
    /// Check names before DNS, reject mixed private/public answer sets
    /// like OsNet, then dial only addresses from that single lookup.
    pub async fn connect(
        &self,
        authority: Authority,
        anchors: &[Vec<u8>],
    ) -> io::Result<ClientSession> {
        let target = self.authorize_connect(&authority)?;
        timeout(self.limits.duration, async {
            let (slot, peers) = match target {
                ConnectTarget::Ip(peer) => (self.reserve()?, vec![peer]),
                ConnectTarget::Host { name, port } => {
                    let slot = self.reserve()?;
                    let worker = self.budget.try_reserve_worker()?;
                    // OS lookups may outlive cancellation. Keep both reservations
                    // until the blocking call actually returns, even on timeout.
                    let pending = slot.clone();
                    let addrs = tokio::task::spawn_blocking(move || {
                        let _pending = pending;
                        let _worker = worker;
                        (name.as_str(), port)
                            .to_socket_addrs()
                            .map(|it| it.collect::<Vec<_>>())
                    })
                    .await
                    .map_err(io::Error::other)??;
                    if addrs.iter().any(|a| is_forbidden_resolved_ip(a.ip())) {
                        return Err(denied());
                    }
                    (slot, addrs)
                }
            };
            let mut last = io::Error::new(io::ErrorKind::NotFound, "no usable address");
            for peer in peers {
                let bind = match peer.ip() {
                    IpAddr::V4(_) => "0.0.0.0:0",
                    IpAddr::V6(_) => "[::]:0",
                };
                let socket = match UdpSocket::bind(bind) {
                    Ok(socket) => socket,
                    Err(error) => {
                        last = error;
                        continue;
                    }
                };
                let client = Client::new(socket, anchors, self.limits)?;
                match client.connect(peer, authority.clone()).await {
                    Ok(mut session) => {
                        session.lease = Some(slot);
                        return Ok(session);
                    }
                    Err(error) => last = error,
                }
            }
            Err(last)
        })
        .await
        .map_err(super::expired)?
    }

    /// Bind only to an allowed IP and port. Port zero requires a wildcard
    /// grant and the address assigned by the OS is checked again.
    pub fn listen(
        &self,
        addr: SocketAddr,
        chain: &[Vec<u8>],
        key: Vec<u8>,
    ) -> io::Result<Listener> {
        self.check_listen(addr)?;
        let slot = self.reserve()?;
        let socket = UdpSocket::bind(addr)?;
        let bound = socket.local_addr()?;
        self.check_listen(bound)?;
        let server = Server::new(socket, chain, key, self.limits)?;
        Ok(Listener {
            server,
            network: self.clone(),
            _slot: slot,
        })
    }
}

/// Listener and all accepted peers share their originating Net budget.
pub struct Listener {
    server: Server,
    network: Network,
    _slot: Arc<ConnectionLease>,
}

impl Listener {
    /// Return the actual bound address, including any OS-assigned port.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.server.endpoint.local_addr()
    }

    /// Canceled or failed handshakes automatically return their reservation.
    pub async fn accept(&self) -> io::Result<ServerSession> {
        let slot = self.network.reserve()?;
        let mut session = self.server.accept().await?;
        session.lease = Some(slot);
        Ok(session)
    }
}
