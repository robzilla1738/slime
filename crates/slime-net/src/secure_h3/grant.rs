//! Only this layer chooses addresses and binds sockets for Slime callers.
//! Raw endpoints remain available to native embedders with their own policy.
use super::{invalid, Client, ClientSession, Limits, Server, ServerSession};
use http::uri::Authority;
use slime_io::{is_forbidden_resolved_ip, normalize_hostname, parse_host_ip_literal, NetGrant};
use std::{
    io,
    net::{SocketAddr, ToSocketAddrs, UdpSocket},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};
use tokio::time::timeout;

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "HTTP/3 denied by Net grant",
    )
}

pub(super) struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) type Lease = Option<Arc<Slot>>;

/// One HTTP/3 provider per granted runtime. Its clones share a single
/// admission limit, including in-flight handshakes and pending accepts.
#[derive(Clone)]
pub struct Network {
    grant: Arc<NetGrant>,
    limits: Limits,
    live: Arc<AtomicUsize>,
}

impl Network {
    /// Retain an immutable snapshot of the granted addresses and limits.
    pub fn new(grant: NetGrant, limits: Limits) -> Self {
        Self {
            grant: Arc::new(grant),
            limits,
            live: Arc::default(),
        }
    }

    fn reserve(&self) -> io::Result<Arc<Slot>> {
        let mut used = self.live.load(Ordering::Acquire);
        loop {
            if used >= self.grant.max_connections {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "HTTP/3 connection limit",
                ));
            }
            match self.live.compare_exchange_weak(
                used,
                used + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(current) => used = current,
            }
        }
        Ok(Arc::new(Slot(self.live.clone())))
    }

    /// The peer address is never supplied separately by the program.
    /// Check names before DNS, reject mixed private/public answer sets
    /// like OsNet, then dial only addresses from that single lookup.
    pub async fn connect(
        &self,
        authority: Authority,
        anchors: &[Vec<u8>],
    ) -> io::Result<ClientSession> {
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
        timeout(self.limits.duration, async {
            let (slot, peers) = if let Some(ip) = parse_host_ip_literal(host) {
                let peer = SocketAddr::new(ip, port);
                self.grant.check_connect_std(peer).map_err(|_| denied())?;
                (self.reserve()?, vec![peer])
            } else {
                let name = normalize_hostname(host).map_err(|_| invalid("invalid HTTPS host"))?;
                if !self.grant.allow_dns {
                    return Err(denied());
                }
                self.grant
                    .check_connect_host(&name, port)
                    .map_err(|_| denied())?;
                let slot = self.reserve()?;
                // OS lookups may outlive cancellation. Keep the reservation
                // until the blocking call actually returns, even on timeout.
                let pending = slot.clone();
                let addrs = tokio::task::spawn_blocking(move || {
                    let _pending = pending;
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
            };
            let mut last = io::Error::new(io::ErrorKind::NotFound, "no usable address");
            for peer in peers {
                let bind = if peer.is_ipv4() {
                    "0.0.0.0:0"
                } else {
                    "[::]:0"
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
        self.grant.check_listen_std(addr).map_err(|_| denied())?;
        let slot = self.reserve()?;
        let socket = UdpSocket::bind(addr)?;
        let bound = socket.local_addr()?;
        self.grant.check_listen_std(bound).map_err(|_| denied())?;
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
    _slot: Arc<Slot>,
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
