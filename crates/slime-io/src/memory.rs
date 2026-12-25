//! Zero-syscall deterministic in-memory capability providers (`Fs.Memory`, `Net.Loopback`,
//! `Clock.Fixed`, `Env.Memory`, `Args.Memory`, `Console.Capture`, `StubProcess`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::{
    fnv1a64, ArgsCap, ClockCap, ConsoleCap, EnvCap, FsCap, FsMetaToken, IoError, IoErrorKind,
    IoResult, ListenerId, NetCap, ProcessCap, ProcessOutput, SocketAddr, StreamId, TimerId, UdpId,
};

#[derive(Clone, Debug)]
struct MemFile {
    data: Vec<u8>,
    inode: u64,
    mtime_ns: u64,
}

/// Deterministic virtual filesystem distinguishing committed vs uncommitted (`unsynced`)
/// state so `T17`/`T20` power-loss tests can drop or tear unsynced writes.
#[derive(Clone, Debug)]
pub struct MemFs {
    committed_dirs: BTreeSet<String>,
    pending_dirs: BTreeSet<String>,
    committed_files: BTreeMap<String, MemFile>,
    pending_files: BTreeMap<String, MemFile>,
    pending_removed: BTreeSet<String>,
    faults: BTreeMap<String, IoErrorKind>,
    next_inode: u64,
    clock_ns: u64,
}

impl Default for MemFs {
    fn default() -> Self {
        Self::new()
    }
}

impl MemFs {
    /// Creates an empty virtual filesystem rooted at `"/"`.
    pub fn new() -> Self {
        let mut committed_dirs = BTreeSet::new();
        committed_dirs.insert("/".to_owned());
        Self {
            committed_dirs,
            pending_dirs: BTreeSet::new(),
            committed_files: BTreeMap::new(),
            pending_files: BTreeMap::new(),
            pending_removed: BTreeSet::new(),
            faults: BTreeMap::new(),
            next_inode: 1,
            clock_ns: 1_000,
        }
    }

    /// Injects a one-shot fault (`NoSpace`, `Io`, etc.) for `path` (or `"*"` for any path).
    pub fn inject_fault(&mut self, path: &str, kind: IoErrorKind) {
        self.faults.insert(normalize_path(path), kind);
    }

    /// Simulates sudden power loss by discarding all uncommitted writes/renames/removals
    /// since the last `sync`. Returns the count of rolled-back pending operations.
    pub fn simulate_power_loss(&mut self) -> usize {
        let count = self.pending_files.len() + self.pending_dirs.len() + self.pending_removed.len();
        self.pending_files.clear();
        self.pending_dirs.clear();
        self.pending_removed.clear();
        count
    }

    /// Simulates torn writes on uncommitted files by truncating each pending file to `keep_bytes`
    /// (leaving committed files untouched).
    pub fn simulate_torn_writes(&mut self, keep_bytes: usize) -> usize {
        let mut torn = 0usize;
        for f in self.pending_files.values_mut() {
            if f.data.len() > keep_bytes {
                f.data.truncate(keep_bytes);
                torn += 1;
            }
        }
        torn
    }

    /// Commits every pending change atomically across the filesystem.
    pub fn sync_all(&mut self) {
        for d in std::mem::take(&mut self.pending_dirs) {
            self.committed_dirs.insert(d);
        }
        for p in std::mem::take(&mut self.pending_removed) {
            self.committed_files.remove(&p);
            self.committed_dirs.remove(&p);
        }
        for (p, f) in std::mem::take(&mut self.pending_files) {
            self.committed_files.insert(p, f);
        }
    }

    fn take_fault(&mut self, norm: &str) -> IoResult<()> {
        if let Some(kind) = self.faults.remove(norm) {
            return Err(IoError::new(kind, format!("injected fault on {norm}")));
        }
        if let Some(kind) = self.faults.remove("/*") {
            return Err(IoError::new(kind, format!("injected global fault on {norm}")));
        }
        Ok(())
    }

    fn tick(&mut self) -> u64 {
        self.clock_ns += 1_000;
        self.clock_ns
    }

    fn lookup_file(&self, norm: &str) -> Option<&MemFile> {
        if self.pending_removed.contains(norm) {
            return None;
        }
        self.pending_files
            .get(norm)
            .or_else(|| self.committed_files.get(norm))
    }

    fn dir_exists(&self, norm: &str) -> bool {
        !self.pending_removed.contains(norm)
            && (self.pending_dirs.contains(norm) || self.committed_dirs.contains(norm))
    }
}

impl FsCap for MemFs {
    fn read(&mut self, path: &str) -> IoResult<Vec<u8>> {
        let norm = normalize_path(path);
        self.take_fault(&norm)?;
        self.lookup_file(&norm)
            .map(|f| f.data.clone())
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, format!("missing file {norm}")))
    }

    fn write(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        let norm = normalize_path(path);
        self.take_fault(&norm)?;
        if let Some(parent) = parent_dir(&norm) {
            if !self.dir_exists(&parent) {
                return Err(IoError::new(
                    IoErrorKind::NotFound,
                    format!("missing parent dir {parent}"),
                ));
            }
        }
        let mtime_ns = self.tick();
        let inode = self.lookup_file(&norm).map(|f| f.inode).unwrap_or_else(|| {
            let id = self.next_inode;
            self.next_inode += 1;
            id
        });
        self.pending_removed.remove(&norm);
        self.pending_files.insert(
            norm,
            MemFile {
                data: data.to_vec(),
                inode,
                mtime_ns,
            },
        );
        Ok(())
    }

    fn append(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        let norm = normalize_path(path);
        self.take_fault(&norm)?;
        if let Some(parent) = parent_dir(&norm) {
            if !self.dir_exists(&parent) {
                return Err(IoError::new(
                    IoErrorKind::NotFound,
                    format!("missing parent dir {parent}"),
                ));
            }
        }
        let mut buf = self
            .lookup_file(&norm)
            .map(|f| f.data.clone())
            .unwrap_or_default();
        buf.extend_from_slice(data);
        let mtime_ns = self.tick();
        let inode = self.lookup_file(&norm).map(|f| f.inode).unwrap_or_else(|| {
            let id = self.next_inode;
            self.next_inode += 1;
            id
        });
        self.pending_removed.remove(&norm);
        self.pending_files.insert(
            norm,
            MemFile {
                data: buf,
                inode,
                mtime_ns,
            },
        );
        Ok(())
    }

    fn rename(&mut self, from: &str, to: &str) -> IoResult<()> {
        let nf = normalize_path(from);
        let nt = normalize_path(to);
        self.take_fault(&nf)?;
        self.take_fault(&nt)?;
        if let Some(parent) = parent_dir(&nt) {
            if !self.dir_exists(&parent) {
                return Err(IoError::new(
                    IoErrorKind::NotFound,
                    format!("missing parent dir {parent}"),
                ));
            }
        }
        let file = self
            .lookup_file(&nf)
            .cloned()
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, format!("missing source {nf}")))?;
        if nf == nt {
            return Ok(());
        }
        self.pending_files.remove(&nf);
        self.pending_removed.insert(nf);
        self.pending_removed.remove(&nt);
        self.pending_files.insert(nt, file);
        Ok(())
    }

    fn sync(&mut self, path: &str) -> IoResult<()> {
        let norm = normalize_path(path);
        self.take_fault(&norm)?;
        if let Some(parent) = parent_dir(&norm) {
            if self.pending_dirs.remove(&parent) {
                self.committed_dirs.insert(parent);
            }
        }
        if self.pending_dirs.remove(&norm) {
            self.committed_dirs.insert(norm.clone());
        }
        if let Some(f) = self.pending_files.remove(&norm) {
            self.committed_files.insert(norm.clone(), f);
        }
        if self.pending_removed.remove(&norm) {
            self.committed_files.remove(&norm);
            self.committed_dirs.remove(&norm);
        }
        Ok(())
    }

    fn remove(&mut self, path: &str) -> IoResult<()> {
        let norm = normalize_path(path);
        self.take_fault(&norm)?;
        if self.lookup_file(&norm).is_none() && !self.dir_exists(&norm) {
            return Err(IoError::new(
                IoErrorKind::NotFound,
                format!("cannot remove missing {norm}"),
            ));
        }
        self.pending_files.remove(&norm);
        self.pending_dirs.remove(&norm);
        self.pending_removed.insert(norm);
        Ok(())
    }

    fn mkdir_all(&mut self, path: &str) -> IoResult<()> {
        let norm = normalize_path(path);
        self.take_fault(&norm)?;
        let mut acc = String::new();
        for seg in norm.split('/').filter(|s| !s.is_empty()) {
            acc.push('/');
            acc.push_str(seg);
            self.pending_removed.remove(&acc);
            if !self.committed_dirs.contains(&acc) {
                self.pending_dirs.insert(acc.clone());
            }
        }
        Ok(())
    }

    fn read_dir(&mut self, path: &str) -> IoResult<Vec<String>> {
        let norm = normalize_path(path);
        self.take_fault(&norm)?;
        if !self.dir_exists(&norm) {
            return Err(IoError::new(
                IoErrorKind::NotFound,
                format!("missing dir {norm}"),
            ));
        }
        let prefix = if norm == "/" {
            "/".to_owned()
        } else {
            format!("{norm}/")
        };
        let mut names = BTreeSet::new();
        let all_paths = self
            .committed_files
            .keys()
            .chain(self.pending_files.keys())
            .chain(self.committed_dirs.iter())
            .chain(self.pending_dirs.iter());
        for p in all_paths {
            if self.pending_removed.contains(p) {
                continue;
            }
            if let Some(rest) = p.strip_prefix(&prefix) {
                if !rest.is_empty() && !rest.contains('/') {
                    names.insert(rest.to_owned());
                }
            }
        }
        Ok(names.into_iter().collect())
    }

    fn stat(&mut self, path: &str) -> IoResult<FsMetaToken> {
        let norm = normalize_path(path);
        self.take_fault(&norm)?;
        if let Some(f) = self.lookup_file(&norm) {
            return Ok(FsMetaToken {
                path_hash: fnv1a64(norm.as_bytes()),
                dev_inode: f.inode,
                size: f.data.len() as u64,
                mtime_ns: f.mtime_ns,
            });
        }
        if self.dir_exists(&norm) {
            return Ok(FsMetaToken {
                path_hash: fnv1a64(norm.as_bytes()),
                dev_inode: 0,
                size: 0,
                mtime_ns: self.clock_ns,
            });
        }
        Err(IoError::new(
            IoErrorKind::NotFound,
            format!("missing path {norm}"),
        ))
    }
}

fn normalize_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = parts.pop();
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", parts.join("/"))
    }
}

fn parent_dir(norm: &str) -> Option<String> {
    if norm == "/" {
        return None;
    }
    let idx = norm.rfind('/')?;
    if idx == 0 {
        Some("/".to_owned())
    } else {
        Some(norm[..idx].to_owned())
    }
}

#[derive(Clone, Debug)]
struct LoopbackStream {
    local: SocketAddr,
    peer: Option<StreamId>,
    rx: VecDeque<u8>,
    closed: bool,
}

#[derive(Clone, Debug)]
struct LoopbackListener {
    addr: SocketAddr,
    backlog: VecDeque<(StreamId, SocketAddr)>,
}

#[derive(Clone, Debug)]
struct LoopbackUdp {
    addr: SocketAddr,
    inbox: VecDeque<(Vec<u8>, SocketAddr)>,
}

/// Deterministic zero-syscall multi-endpoint TCP/UDP/DNS loopback switch
/// with partition and packet-drop fault hooks for `T17`.
#[derive(Clone, Debug, Default)]
pub struct LoopbackNet {
    listeners: BTreeMap<ListenerId, LoopbackListener>,
    listener_by_addr: BTreeMap<SocketAddr, ListenerId>,
    streams: BTreeMap<StreamId, LoopbackStream>,
    udp_sockets: BTreeMap<UdpId, LoopbackUdp>,
    udp_by_addr: BTreeMap<SocketAddr, UdpId>,
    dns: BTreeMap<String, Vec<[u8; 4]>>,
    partitions: BTreeSet<([u8; 4], [u8; 4])>,
    drop_next_udp_count: usize,
    next_id: u64,
    next_ephemeral_port: u16,
}

impl LoopbackNet {
    /// Creates an empty loopback switch with `"localhost"` mapped to `127.0.0.1`.
    pub fn new() -> Self {
        let mut dns = BTreeMap::new();
        dns.insert("localhost".to_owned(), vec![[127, 0, 0, 1]]);
        Self {
            dns,
            next_id: 1,
            next_ephemeral_port: 49_152,
            ..Self::default()
        }
    }

    /// Adds a deterministic DNS record.
    pub fn add_dns_record(&mut self, host: &str, ip: [u8; 4]) {
        let entry = self.dns.entry(host.to_ascii_lowercase()).or_default();
        entry.push(ip);
        entry.sort();
        entry.dedup();
    }

    /// Installs a symmetric network partition between two virtual IPv4 nodes.
    pub fn partition(&mut self, a: [u8; 4], b: [u8; 4]) {
        self.partitions.insert((a, b));
        self.partitions.insert((b, a));
    }

    /// Clears a network partition between two virtual IPv4 nodes.
    pub fn heal(&mut self, a: [u8; 4], b: [u8; 4]) {
        self.partitions.remove(&(a, b));
        self.partitions.remove(&(b, a));
    }

    /// Drops the next `n` UDP datagrams sent through this switch.
    pub fn drop_next_udp(&mut self, n: usize) {
        self.drop_next_udp_count += n;
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn resolve_port(&mut self, addr: SocketAddr) -> SocketAddr {
        if addr.port != 0 {
            return addr;
        }
        let port = self.next_ephemeral_port;
        self.next_ephemeral_port = self.next_ephemeral_port.wrapping_add(1).max(49_152);
        SocketAddr::new(addr.ip, port)
    }

    fn is_partitioned(&self, a: [u8; 4], b: [u8; 4]) -> bool {
        self.partitions.contains(&(a, b))
    }
}

impl NetCap for LoopbackNet {
    fn tcp_listen(&mut self, addr: SocketAddr) -> IoResult<ListenerId> {
        let bound = self.resolve_port(addr);
        if self.listener_by_addr.contains_key(&bound) {
            return Err(IoError::new(
                IoErrorKind::AlreadyExists,
                format!("address already bound: {:?}", bound),
            ));
        }
        let id = ListenerId(self.alloc_id());
        self.listeners.insert(
            id,
            LoopbackListener {
                addr: bound,
                backlog: VecDeque::new(),
            },
        );
        self.listener_by_addr.insert(bound, id);
        Ok(id)
    }

    fn tcp_local_addr(&self, listener: ListenerId) -> IoResult<SocketAddr> {
        self.listeners
            .get(&listener)
            .map(|l| l.addr)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown listener"))
    }

    fn tcp_accept(&mut self, listener: ListenerId) -> IoResult<(StreamId, SocketAddr)> {
        let l = self
            .listeners
            .get_mut(&listener)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown listener"))?;
        l.backlog
            .pop_front()
            .ok_or_else(|| IoError::new(IoErrorKind::WouldBlock, "no pending connection"))
    }

    fn tcp_connect(&mut self, addr: SocketAddr) -> IoResult<StreamId> {
        let client_addr = self.resolve_port(SocketAddr::new([127, 0, 0, 1], 0));
        if self.is_partitioned(client_addr.ip, addr.ip) {
            return Err(IoError::new(
                IoErrorKind::ConnectionRefused,
                "network partitioned",
            ));
        }
        let &lid = self
            .listener_by_addr
            .get(&addr)
            .ok_or_else(|| IoError::new(IoErrorKind::ConnectionRefused, "no listener"))?;
        let cid = StreamId(self.alloc_id());
        let sid = StreamId(self.alloc_id());
        self.streams.insert(
            cid,
            LoopbackStream {
                local: client_addr,
                peer: Some(sid),
                rx: VecDeque::new(),
                closed: false,
            },
        );
        self.streams.insert(
            sid,
            LoopbackStream {
                local: addr,
                peer: Some(cid),
                rx: VecDeque::new(),
                closed: false,
            },
        );
        if let Some(l) = self.listeners.get_mut(&lid) {
            l.backlog.push_back((sid, client_addr));
        }
        Ok(cid)
    }

    fn tcp_read(&mut self, stream: StreamId, buf: &mut [u8]) -> IoResult<usize> {
        let s = self
            .streams
            .get_mut(&stream)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown stream"))?;
        if s.rx.is_empty() {
            if s.closed {
                return Ok(0);
            }
            return Err(IoError::new(IoErrorKind::WouldBlock, "no data ready"));
        }
        let n = buf.len().min(s.rx.len());
        for slot in buf.iter_mut().take(n) {
            if let Some(b) = s.rx.pop_front() {
                *slot = b;
            }
        }
        Ok(n)
    }

    fn tcp_write(&mut self, stream: StreamId, buf: &[u8]) -> IoResult<usize> {
        let (local, peer_id) = {
            let s = self
                .streams
                .get(&stream)
                .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown stream"))?;
            if s.closed {
                return Err(IoError::new(IoErrorKind::ConnectionReset, "stream closed"));
            }
            (s.local, s.peer)
        };
        let Some(pid) = peer_id else {
            return Err(IoError::new(IoErrorKind::ConnectionReset, "no peer"));
        };
        let peer_ip = self
            .streams
            .get(&pid)
            .ok_or_else(|| IoError::new(IoErrorKind::ConnectionReset, "peer gone"))?
            .local
            .ip;
        if self.is_partitioned(local.ip, peer_ip) {
            return Err(IoError::new(
                IoErrorKind::ConnectionReset,
                "network partitioned",
            ));
        }
        let peer = self
            .streams
            .get_mut(&pid)
            .ok_or_else(|| IoError::new(IoErrorKind::ConnectionReset, "peer gone"))?;
        peer.rx.extend(buf.iter().copied());
        Ok(buf.len())
    }

    fn tcp_close(&mut self, stream: StreamId) {
        if let Some(s) = self.streams.remove(&stream) {
            if let Some(pid) = s.peer {
                if let Some(p) = self.streams.get_mut(&pid) {
                    p.closed = true;
                    p.peer = None;
                }
            }
        }
    }

    fn listener_close(&mut self, listener: ListenerId) {
        if let Some(l) = self.listeners.remove(&listener) {
            self.listener_by_addr.remove(&l.addr);
        }
    }

    fn udp_bind(&mut self, addr: SocketAddr) -> IoResult<UdpId> {
        let bound = self.resolve_port(addr);
        if self.udp_by_addr.contains_key(&bound) {
            return Err(IoError::new(
                IoErrorKind::AlreadyExists,
                "UDP address already bound",
            ));
        }
        let id = UdpId(self.alloc_id());
        self.udp_sockets.insert(
            id,
            LoopbackUdp {
                addr: bound,
                inbox: VecDeque::new(),
            },
        );
        self.udp_by_addr.insert(bound, id);
        Ok(id)
    }

    fn udp_local_addr(&self, socket: UdpId) -> IoResult<SocketAddr> {
        self.udp_sockets
            .get(&socket)
            .map(|s| s.addr)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown UDP socket"))
    }

    fn udp_send_to(&mut self, socket: UdpId, data: &[u8], to: SocketAddr) -> IoResult<usize> {
        let from = self
            .udp_sockets
            .get(&socket)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown UDP socket"))?
            .addr;
        if self.drop_next_udp_count > 0 {
            self.drop_next_udp_count -= 1;
            return Ok(data.len());
        }
        if self.is_partitioned(from.ip, to.ip) {
            return Ok(data.len());
        }
        if let Some(&dst_id) = self.udp_by_addr.get(&to) {
            if let Some(dst) = self.udp_sockets.get_mut(&dst_id) {
                dst.inbox.push_back((data.to_vec(), from));
            }
        }
        Ok(data.len())
    }

    fn udp_recv_from(&mut self, socket: UdpId, buf: &mut [u8]) -> IoResult<(usize, SocketAddr)> {
        let s = self
            .udp_sockets
            .get_mut(&socket)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown UDP socket"))?;
        let (pkt, from) = s
            .inbox
            .pop_front()
            .ok_or_else(|| IoError::new(IoErrorKind::WouldBlock, "no datagram ready"))?;
        let n = buf.len().min(pkt.len());
        buf[..n].copy_from_slice(&pkt[..n]);
        Ok((n, from))
    }

    fn udp_close(&mut self, socket: UdpId) {
        if let Some(s) = self.udp_sockets.remove(&socket) {
            self.udp_by_addr.remove(&s.addr);
        }
    }

    fn dns_resolve(&mut self, host: &str) -> IoResult<Vec<[u8; 4]>> {
        self.dns
            .get(&host.to_ascii_lowercase())
            .cloned()
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, format!("unknown host {host}")))
    }
}

/// Deterministic discrete-event virtual clock (`Clock.Fixed`).
#[derive(Clone, Debug)]
pub struct FixedClock {
    now_ns: u64,
    last_delta_ns: u64,
    unix_epoch_ms: u64,
    fixed_dt_ns: u64,
    timers: BTreeMap<u64, Vec<TimerId>>,
    next_timer: u64,
}

impl FixedClock {
    /// Creates a virtual clock starting at `0 ns` with fixed step `fixed_dt_ns`.
    pub fn new(unix_epoch_ms: u64, fixed_dt_ns: u64) -> Self {
        Self {
            now_ns: 0,
            last_delta_ns: 0,
            unix_epoch_ms,
            fixed_dt_ns,
            timers: BTreeMap::new(),
            next_timer: 1,
        }
    }

    /// Advances virtual monotonic and Unix time by `ns` nanoseconds.
    pub fn advance_ns(&mut self, ns: u64) {
        self.now_ns = self.now_ns.saturating_add(ns);
    }

    /// Jumps virtual time directly to the earliest pending timer deadline.
    pub fn advance_to_next_timer(&mut self) -> Option<(TimerId, u64)> {
        let (&deadline, ids) = self.timers.iter_mut().next()?;
        let id = ids.remove(0);
        if ids.is_empty() {
            self.timers.remove(&deadline);
        }
        if deadline > self.now_ns {
            self.now_ns = deadline;
        }
        Some((id, deadline))
    }
}

impl ClockCap for FixedClock {
    fn now_ns(&mut self) -> u64 {
        self.now_ns
    }

    fn unix_ms(&mut self) -> u64 {
        self.unix_epoch_ms.saturating_add(self.now_ns / 1_000_000)
    }

    fn delta_secs(&mut self) -> f64 {
        let dt = if self.now_ns > self.last_delta_ns {
            self.now_ns - self.last_delta_ns
        } else {
            self.fixed_dt_ns
        };
        self.last_delta_ns = self.now_ns;
        (dt as f64) * 1e-9
    }

    fn sleep_until_ns(&mut self, deadline_ns: u64) -> TimerId {
        let id = TimerId(self.next_timer);
        self.next_timer += 1;
        self.timers.entry(deadline_ns).or_default().push(id);
        id
    }

    fn poll_ready_timers(&mut self) -> Vec<TimerId> {
        let mut ready = Vec::new();
        let due_keys: Vec<u64> = self
            .timers
            .range(..=self.now_ns)
            .map(|(&k, _)| k)
            .collect();
        for k in due_keys {
            if let Some(ids) = self.timers.remove(&k) {
                ready.extend(ids);
            }
        }
        ready
    }
}

/// Deterministic in-memory environment map (`Env.Memory`).
#[derive(Clone, Debug, Default)]
pub struct MemEnv {
    vars: BTreeMap<String, String>,
}

impl MemEnv {
    /// Creates an empty environment store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces an environment variable.
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.vars.insert(key.into(), value.into());
    }
}

impl EnvCap for MemEnv {
    fn get_var(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }

    fn list_vars(&self) -> Vec<(String, String)> {
        self.vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }
}

/// Deterministic in-memory command-line arguments (`Args.Memory`).
#[derive(Clone, Debug, Default)]
pub struct MemArgs {
    items: Vec<String>,
}

impl MemArgs {
    /// Creates an argument provider with `items`.
    pub fn new(items: Vec<String>) -> Self {
        Self { items }
    }
}

impl ArgsCap for MemArgs {
    fn args(&self) -> Vec<String> {
        self.items.clone()
    }
}

/// Capturing console provider (`Console.Capture`).
#[derive(Clone, Debug, Default)]
pub struct CaptureConsole {
    /// Captured stdout bytes.
    pub stdout: Vec<u8>,
    /// Captured stderr bytes.
    pub stderr: Vec<u8>,
}

impl CaptureConsole {
    /// Creates an empty console capture buffer.
    pub fn new() -> Self {
        Self::default()
    }
}

impl ConsoleCap for CaptureConsole {
    fn write_stdout(&mut self, data: &[u8]) -> IoResult<()> {
        self.stdout.extend_from_slice(data);
        Ok(())
    }

    fn write_stderr(&mut self, data: &[u8]) -> IoResult<()> {
        self.stderr.extend_from_slice(data);
        Ok(())
    }
}

/// Deterministic stub process provider returning canned outputs keyed by program name.
#[derive(Clone, Debug, Default)]
pub struct StubProcess {
    responses: BTreeMap<String, ProcessOutput>,
}

impl StubProcess {
    /// Creates an empty stub process registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a canned output for `program`.
    pub fn register(&mut self, program: impl Into<String>, output: ProcessOutput) {
        self.responses.insert(program.into(), output);
    }
}

impl ProcessCap for StubProcess {
    fn run(&mut self, program: &str, _args: &[&str], _stdin_data: &[u8]) -> IoResult<ProcessOutput> {
        self.responses
            .get(program)
            .cloned()
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, format!("no stub for {program}")))
    }
}
