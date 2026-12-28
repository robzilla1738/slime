//! Real OS capability providers (`Fs.Os`, `Net.Os`, `Clock.Os`, `Env.Os`, `Args.Os`,
//! `Console.Os`, `Process.Os`) implemented in pure safe Rust (`#![forbid(unsafe_code)]`).

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{
    Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream, ToSocketAddrs, UdpSocket,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{
    fnv1a64, ready, resolve_os_rooted_path, ArgsCap, CancelToken, ClockCap, ConsoleCap, Deadline,
    EnvCap, FileHandle, FileMeta, FsCap, FsGrant, FsHandleCap, FsMetaToken, HandleTable,
    IoError, IoErrorKind, IoResult, ListenerHandle, ListenerId, NetCap, NetGrant, NetHandleCap,
    OpenMode, ProcessCap, ProcessOutput, SocketAddr, StreamHandle, StreamId, TimerId, UdpId,
};

fn map_io_err(err: io::Error) -> IoError {
    let kind = match err.kind() {
        io::ErrorKind::NotFound => IoErrorKind::NotFound,
        io::ErrorKind::AlreadyExists => IoErrorKind::AlreadyExists,
        io::ErrorKind::PermissionDenied => IoErrorKind::PermissionDenied,
        io::ErrorKind::WouldBlock => IoErrorKind::WouldBlock,
        io::ErrorKind::ConnectionRefused => IoErrorKind::ConnectionRefused,
        io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe => IoErrorKind::ConnectionReset,
        io::ErrorKind::InvalidInput => IoErrorKind::InvalidInput,
        io::ErrorKind::Unsupported => IoErrorKind::NotSupported,
        io::ErrorKind::TimedOut => IoErrorKind::TimedOut,
        io::ErrorKind::StorageFull => IoErrorKind::NoSpace,
        _ => IoErrorKind::Io,
    };
    IoError::new(kind, err.to_string())
}

fn to_std_addr(addr: SocketAddr) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::from(addr.ip), addr.port)
}

fn from_std_addr(addr: std::net::SocketAddr) -> IoResult<SocketAddr> {
    match addr {
        std::net::SocketAddr::V4(v4) => Ok(SocketAddr::new(v4.ip().octets(), v4.port())),
        std::net::SocketAddr::V6(_) => Err(IoError::new(
            IoErrorKind::NotSupported,
            "IPv6 address not supported by IPv4 SocketAddr",
        )),
    }
}

/// Real OS console provider.
#[derive(Default)]
pub struct OsConsole;

impl ConsoleCap for OsConsole {
    fn write_stdout(&mut self, data: &[u8]) -> IoResult<()> {
        let mut out = io::stdout().lock();
        out.write_all(data).map_err(map_io_err)?;
        out.flush().map_err(map_io_err)
    }

    fn write_stderr(&mut self, data: &[u8]) -> IoResult<()> {
        let mut err = io::stderr().lock();
        err.write_all(data).map_err(map_io_err)?;
        err.flush().map_err(map_io_err)
    }
}

/// Real OS filesystem provider with sorted deterministic `read_dir` and metadata tokens.
#[derive(Default)]
pub struct OsFs;

impl FsCap for OsFs {
    fn read(&mut self, path: &str) -> IoResult<Vec<u8>> {
        fs::read(path).map_err(map_io_err)
    }

    fn write(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        fs::write(path, data).map_err(map_io_err)
    }

    fn append(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(map_io_err)?;
        f.write_all(data).map_err(map_io_err)
    }

    fn rename(&mut self, from: &str, to: &str) -> IoResult<()> {
        fs::rename(from, to).map_err(map_io_err)
    }

    fn sync(&mut self, path: &str) -> IoResult<()> {
        let f = File::open(path).map_err(map_io_err)?;
        f.sync_all().map_err(map_io_err)
    }

    fn remove(&mut self, path: &str) -> IoResult<()> {
        let p = Path::new(path);
        let meta = fs::metadata(p).map_err(map_io_err)?;
        if meta.is_dir() {
            fs::remove_dir(p).map_err(map_io_err)
        } else {
            fs::remove_file(p).map_err(map_io_err)
        }
    }

    fn mkdir_all(&mut self, path: &str) -> IoResult<()> {
        fs::create_dir_all(path).map_err(map_io_err)
    }

    fn read_dir(&mut self, path: &str) -> IoResult<Vec<String>> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(path).map_err(map_io_err)? {
            let entry = entry.map_err(map_io_err)?;
            entries.push(entry.file_name().to_string_lossy().into_owned());
        }
        entries.sort();
        Ok(entries)
    }

    fn stat(&mut self, path: &str) -> IoResult<FsMetaToken> {
        let meta = fs::metadata(path).map_err(map_io_err)?;
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let dev_inode = unix_dev_inode(&meta);
        Ok(FsMetaToken {
            path_hash: fnv1a64(path.as_bytes()),
            dev_inode,
            size: meta.len(),
            mtime_ns,
        })
    }
}

#[cfg(unix)]
fn unix_dev_inode(meta: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.dev().rotate_left(32) ^ meta.ino()
}

#[cfg(not(unix))]
fn unix_dev_inode(_meta: &fs::Metadata) -> u64 {
    0
}

/// Rooted OS filesystem provider enforcing [`FsGrant`] containment (`..` and symlink
/// escapes blocked), readonly enforcement, size limits, and generational [`FileHandle`]s.
///
/// Note: because `slime-io` stays `#![forbid(unsafe_code)]` with zero external crates,
/// [`Self::open_file`] checks `symlink_metadata` before `OpenOptions::open` (leaving a
/// userspace TOCTOU window). Security-sensitive native hosts MUST use
/// `runtime/slime-rt-io/slime_io_v1.c`, which walks components with `openat` + `O_NOFOLLOW`.
pub struct RootedOsFs {
    grant: FsGrant,
    canonical_root: Option<PathBuf>,
    handles: HandleTable<OpenOsFile>,
}

struct OpenOsFile {
    file: File,
    path: PathBuf,
    mode: OpenMode,
}

impl Default for RootedOsFs {
    fn default() -> Self {
        Self::denied()
    }
}

impl RootedOsFs {
    /// Creates a provider denying all ambient OS filesystem access.
    pub fn denied() -> Self {
        Self {
            grant: FsGrant::Denied,
            canonical_root: None,
            handles: HandleTable::new(1),
        }
    }

    /// Creates a provider rooted strictly inside `grant`'s directory.
    pub fn with_grant(grant: FsGrant) -> IoResult<Self> {
        let (canonical_root, max_handles) = match &grant {
            FsGrant::Denied => (None, 1),
            FsGrant::Rooted {
                root,
                max_open_handles,
                ..
            } => {
                let canon = fs::canonicalize(root).map_err(map_io_err)?;
                (Some(canon), (*max_open_handles).max(1))
            }
        };
        Ok(Self {
            grant,
            canonical_root,
            handles: HandleTable::new(max_handles),
        })
    }

    fn resolve(&self, path: &str, write: bool) -> IoResult<(PathBuf, usize)> {
        let (readonly, max_file_bytes) = match &self.grant {
            FsGrant::Denied => {
                return Err(IoError::new(
                    IoErrorKind::PermissionDenied,
                    "Fs grant denied (ambient OS filesystem access blocked)",
                ));
            }
            FsGrant::Rooted {
                readonly,
                max_file_bytes,
                ..
            } => (*readonly, *max_file_bytes),
        };
        if write && readonly {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "Fs grant is read-only",
            ));
        }
        let canon = self.canonical_root.as_ref().ok_or_else(|| {
            IoError::new(IoErrorKind::PermissionDenied, "Fs grant has no root dir")
        })?;
        Ok((resolve_os_rooted_path(canon, path)?, max_file_bytes))
    }

    fn meta_from_os(path: &Path, meta: &fs::Metadata) -> FileMeta {
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        FileMeta {
            token: FsMetaToken {
                path_hash: fnv1a64(path.to_string_lossy().as_bytes()),
                dev_inode: unix_dev_inode(meta),
                size: meta.len(),
                mtime_ns,
            },
            is_dir: meta.is_dir(),
            is_symlink: meta.file_type().is_symlink(),
        }
    }
}

impl FsHandleCap for RootedOsFs {
    fn open_file(&mut self, path: &str, mode: OpenMode) -> IoResult<FileHandle> {
        if !mode.read && !mode.write && !mode.append {
            return Err(IoError::new(
                IoErrorKind::InvalidInput,
                "open mode must enable read, write, or append",
            ));
        }
        let need_write = mode.write || mode.create || mode.truncate || mode.append;
        let (resolved, _) = self.resolve(path, need_write)?;
        let mut opts = OpenOptions::new();
        opts.read(mode.read)
            .write(mode.write)
            .create(mode.create)
            .truncate(mode.truncate)
            .append(mode.append);
        let file = opts.open(&resolved).map_err(map_io_err)?;
        let id = self.handles.insert(OpenOsFile {
            file,
            path: resolved,
            mode,
        })?;
        Ok(FileHandle(id))
    }

    fn read_file(&mut self, handle: FileHandle, buf: &mut [u8]) -> IoResult<usize> {
        let entry = self.handles.get_mut(handle.0)?;
        if !entry.mode.read {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "file not opened for reading",
            ));
        }
        loop {
            match entry.file.read(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(map_io_err(e)),
            }
        }
    }

    fn write_file(&mut self, handle: FileHandle, data: &[u8]) -> IoResult<usize> {
        let max_bytes = match &self.grant {
            FsGrant::Rooted { max_file_bytes, .. } => *max_file_bytes,
            FsGrant::Denied => {
                return Err(IoError::new(
                    IoErrorKind::PermissionDenied,
                    "Fs grant denied",
                ));
            }
        };
        let entry = self.handles.get_mut(handle.0)?;
        if !entry.mode.write && !entry.mode.append {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "file not opened for writing",
            ));
        }
        if max_bytes > 0 {
            let cur_len = entry.file.metadata().map_err(map_io_err)?.len() as usize;
            if cur_len.saturating_add(data.len()) > max_bytes {
                return Err(IoError::new(
                    IoErrorKind::NoSpace,
                    format!("write exceeds grant max_file_bytes ({max_bytes})"),
                ));
            }
        }
        loop {
            match entry.file.write(data) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(map_io_err(e)),
            }
        }
    }

    fn file_meta(&mut self, handle: FileHandle) -> IoResult<FileMeta> {
        let entry = self.handles.get(handle.0)?;
        let meta = entry.file.metadata().map_err(map_io_err)?;
        Ok(Self::meta_from_os(&entry.path, &meta))
    }

    fn sync_file(&mut self, handle: FileHandle) -> IoResult<()> {
        let entry = self.handles.get(handle.0)?;
        entry.file.sync_all().map_err(map_io_err)
    }

    fn close_file(&mut self, handle: FileHandle) -> IoResult<()> {
        let mut entry = self.handles.remove(handle.0)?;
        if entry.mode.write || entry.mode.append {
            entry.file.flush().map_err(map_io_err)?;
        }
        drop(entry.file);
        Ok(())
    }

    fn stat_path(&mut self, path: &str) -> IoResult<FileMeta> {
        let (resolved, _) = self.resolve(path, false)?;
        let meta = fs::symlink_metadata(&resolved).map_err(map_io_err)?;
        Ok(Self::meta_from_os(&resolved, &meta))
    }

    fn write_atomic_rooted(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let (dest, max) = self.resolve(path, true)?;
        if max != 0 && data.len() > max {
            return Err(IoError::new(IoErrorKind::NoSpace, "write exceeds grant"));
        }
        if dest.is_dir() {
            return Err(IoError::new(IoErrorKind::InvalidInput, "expected a file"));
        }
        let parent = dest.parent().ok_or_else(|| IoError::new(IoErrorKind::InvalidInput, "missing parent"))?;
        for _ in 0..128 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let tmp = parent.join(format!(".slime-{}-{id}.tmp", std::process::id()));
            if tmp == dest { continue; }
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = match options.open(&tmp) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(map_io_err(e)),
            };
            let result = file.write_all(data).and_then(|()| file.sync_all());
            drop(file);
            if let Err(e) = result.and_then(|()| fs::rename(&tmp, &dest)) {
                let _ = fs::remove_file(&tmp);
                return Err(map_io_err(e));
            }
            #[cfg(unix)]
            File::open(parent).and_then(|dir| dir.sync_all()).map_err(map_io_err)?;
            return Ok(());
        }
        Err(IoError::new(IoErrorKind::AlreadyExists, "temporary names exhausted"))
    }

    fn rename_rooted(&mut self, from: &str, to: &str) -> IoResult<()> {
        let (rf, _) = self.resolve(from, true)?;
        let (rt, _) = self.resolve(to, true)?;
        fs::rename(rf, rt).map_err(map_io_err)
    }

    fn sync_dir(&mut self, path: &str) -> IoResult<()> {
        let (resolved, _) = self.resolve(path, false)?;
        let dir = File::open(resolved).map_err(map_io_err)?;
        dir.sync_all().map_err(map_io_err)
    }

    fn remove_rooted(&mut self, path: &str) -> IoResult<()> {
        let (resolved, _) = self.resolve(path, true)?;
        let meta = fs::symlink_metadata(&resolved).map_err(map_io_err)?;
        if meta.is_dir() {
            fs::remove_dir(resolved).map_err(map_io_err)
        } else {
            fs::remove_file(resolved).map_err(map_io_err)
        }
    }

    fn mkdir_all_rooted(&mut self, path: &str) -> IoResult<()> {
        let (resolved, _) = self.resolve(path, true)?;
        fs::create_dir_all(resolved).map_err(map_io_err)
    }

    fn read_dir_rooted(&mut self, path: &str) -> IoResult<Vec<String>> {
        let (resolved, _) = self.resolve(path, false)?;
        let mut entries = Vec::new();
        for entry in fs::read_dir(resolved).map_err(map_io_err)? {
            let entry = entry.map_err(map_io_err)?;
            entries.push(entry.file_name().to_string_lossy().into_owned());
        }
        entries.sort();
        Ok(entries)
    }

    fn live_file_handles(&self) -> usize {
        self.handles.live_count()
    }
}

/// Real OS non-blocking TCP/UDP/DNS provider with [`NetGrant`] enforcement and
/// generation-counted handles for [`NetHandleCap`].
pub struct OsNet {
    grant: NetGrant,
    listeners: BTreeMap<ListenerId, TcpListener>,
    streams: BTreeMap<StreamId, TcpStream>,
    udp_sockets: BTreeMap<UdpId, UdpSocket>,
    listener_handles: HandleTable<TcpListener>,
    stream_handles: HandleTable<OsStreamEntry>,
    next_id: u64,
}

struct OsStreamEntry {
    stream: TcpStream,
    write_closed: bool,
}

impl Default for OsNet {
    /// Denies all ambient network access by default.
    fn default() -> Self {
        Self::denied()
    }
}

impl OsNet {
    /// Creates a new OS network provider granting loopback (`127.0.0.1`) up to `256`
    /// streams (with DNS enabled for v0.0.6 compatibility; use [`Self::default`] or
    /// [`Self::denied`] for deny-by-default sandboxing).
    pub fn new() -> Self {
        Self::with_grant(NetGrant::loopback_with_dns(256))
    }

    /// Creates an OS network provider denying all ambient networking by default.
    pub fn denied() -> Self {
        Self::with_grant(NetGrant::denied())
    }

    /// Creates an OS network provider enforcing `grant`.
    pub fn with_grant(grant: NetGrant) -> Self {
        let max_conns = grant.max_connections.max(1);
        Self {
            grant,
            listeners: BTreeMap::new(),
            streams: BTreeMap::new(),
            udp_sockets: BTreeMap::new(),
            listener_handles: HandleTable::new(max_conns),
            stream_handles: HandleTable::new(max_conns),
            next_id: 1,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
}

impl NetHandleCap for OsNet {
    fn bind_tcp(&mut self, addr: SocketAddr) -> IoResult<ListenerHandle> {
        self.grant.check_bind(addr)?;
        let listener = TcpListener::bind(to_std_addr(addr)).map_err(map_io_err)?;
        listener.set_nonblocking(true).map_err(map_io_err)?;
        let id = self.listener_handles.insert(listener)?;
        Ok(ListenerHandle(id))
    }

    fn listener_local_addr(&self, listener: ListenerHandle) -> IoResult<SocketAddr> {
        let l = self.listener_handles.get(listener.0)?;
        from_std_addr(l.local_addr().map_err(map_io_err)?)
    }

    fn accept_tcp(&mut self, listener: ListenerHandle) -> IoResult<(StreamHandle, SocketAddr)> {
        if self.stream_handles.live_count() >= self.grant.max_connections {
            return Err(IoError::new(
                IoErrorKind::LimitExceeded,
                format!("connection limit {} reached", self.grant.max_connections),
            ));
        }
        let l = self.listener_handles.get(listener.0)?;
        let (stream, peer) = l.accept().map_err(map_io_err)?;
        stream.set_nonblocking(true).map_err(map_io_err)?;
        let _ = stream.set_nodelay(true);
        let id = self.stream_handles.insert(OsStreamEntry {
            stream,
            write_closed: false,
        })?;
        Ok((StreamHandle(id), from_std_addr(peer)?))
    }

    fn connect_tcp(&mut self, addr: SocketAddr) -> IoResult<StreamHandle> {
        self.grant.check_connect(addr)?;
        if self.stream_handles.live_count() >= self.grant.max_connections {
            return Err(IoError::new(
                IoErrorKind::LimitExceeded,
                format!("connection limit {} reached", self.grant.max_connections),
            ));
        }
        let stream = TcpStream::connect(to_std_addr(addr)).map_err(map_io_err)?;
        stream.set_nonblocking(true).map_err(map_io_err)?;
        let _ = stream.set_nodelay(true);
        let id = self.stream_handles.insert(OsStreamEntry {
            stream,
            write_closed: false,
        })?;
        Ok(StreamHandle(id))
    }

    fn read_stream(&mut self, stream: StreamHandle, buf: &mut [u8]) -> IoResult<usize> {
        let entry = self.stream_handles.get_mut(stream.0)?;
        entry.stream.read(buf).map_err(map_io_err)
    }

    fn write_stream(&mut self, stream: StreamHandle, buf: &[u8]) -> IoResult<usize> {
        let entry = self.stream_handles.get_mut(stream.0)?;
        if entry.write_closed {
            return Err(IoError::new(IoErrorKind::Closed, "write half closed"));
        }
        entry.stream.write(buf).map_err(map_io_err)
    }

    fn poll_ready(
        &mut self,
        stream: StreamHandle,
        interest: u32,
        deadline: Deadline,
        clock: &mut impl ClockCap,
        cancel: &CancelToken,
    ) -> IoResult<u32> {
        if (interest & ready::WRITE) != 0 {
            return Err(IoError::new(
                IoErrorKind::NotSupported,
                "OsNet::poll_ready cannot probe real OS write readiness without unsafe/libc; use slime_net_v1_tcp_poll_ready (poll(2))",
            ));
        }
        loop {
            cancel.check()?;
            let mut flags = 0u32;
            {
                let entry = self.stream_handles.get(stream.0)?;
                if (interest & (ready::READ | ready::HUP | ready::ERROR)) != 0 {
                    let mut byte = [0u8; 1];
                    match entry.stream.peek(&mut byte) {
                        Ok(0) => flags |= ready::READ | ready::HUP,
                        Ok(_) => flags |= ready::READ,
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(_) => flags |= ready::ERROR | ready::HUP,
                    }
                }
            }
            if flags != 0 {
                return Ok(flags);
            }
            deadline.check(clock)?;
            let rem_ns = deadline.remaining_ns(clock);
            let sleep_ns = rem_ns.min(1_000_000);
            if sleep_ns > 0 {
                thread::sleep(Duration::from_nanos(sleep_ns));
            }
        }
    }

    fn shutdown_write(&mut self, stream: StreamHandle) -> IoResult<()> {
        let entry = self.stream_handles.get_mut(stream.0)?;
        entry.write_closed = true;
        entry.stream.shutdown(Shutdown::Write).map_err(map_io_err)
    }

    fn close_stream(&mut self, stream: StreamHandle) -> IoResult<()> {
        let entry = self.stream_handles.remove(stream.0)?;
        drop(entry.stream);
        Ok(())
    }

    fn close_listener(&mut self, listener: ListenerHandle) -> IoResult<()> {
        let l = self.listener_handles.remove(listener.0)?;
        drop(l);
        Ok(())
    }

    fn live_net_handles(&self) -> (usize, usize) {
        (
            self.listener_handles.live_count(),
            self.stream_handles.live_count(),
        )
    }
}

impl NetCap for OsNet {
    fn tcp_listen(&mut self, addr: SocketAddr) -> IoResult<ListenerId> {
        let listener = TcpListener::bind(to_std_addr(addr)).map_err(map_io_err)?;
        listener.set_nonblocking(true).map_err(map_io_err)?;
        let id = ListenerId(self.alloc_id());
        self.listeners.insert(id, listener);
        Ok(id)
    }

    fn tcp_local_addr(&self, listener: ListenerId) -> IoResult<SocketAddr> {
        let l = self
            .listeners
            .get(&listener)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown listener"))?;
        from_std_addr(l.local_addr().map_err(map_io_err)?)
    }

    fn tcp_accept(&mut self, listener: ListenerId) -> IoResult<(StreamId, SocketAddr)> {
        let l = self
            .listeners
            .get(&listener)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown listener"))?;
        let (stream, peer) = l.accept().map_err(map_io_err)?;
        stream.set_nonblocking(true).map_err(map_io_err)?;
        let id = StreamId(self.alloc_id());
        self.streams.insert(id, stream);
        Ok((id, from_std_addr(peer)?))
    }

    fn tcp_connect(&mut self, addr: SocketAddr) -> IoResult<StreamId> {
        let stream = TcpStream::connect(to_std_addr(addr)).map_err(map_io_err)?;
        stream.set_nonblocking(true).map_err(map_io_err)?;
        let id = StreamId(self.alloc_id());
        self.streams.insert(id, stream);
        Ok(id)
    }

    fn tcp_read(&mut self, stream: StreamId, buf: &mut [u8]) -> IoResult<usize> {
        let s = self
            .streams
            .get_mut(&stream)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown stream"))?;
        s.read(buf).map_err(map_io_err)
    }

    fn tcp_write(&mut self, stream: StreamId, buf: &[u8]) -> IoResult<usize> {
        let s = self
            .streams
            .get_mut(&stream)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown stream"))?;
        s.write(buf).map_err(map_io_err)
    }

    fn tcp_close(&mut self, stream: StreamId) {
        self.streams.remove(&stream);
    }

    fn listener_close(&mut self, listener: ListenerId) {
        self.listeners.remove(&listener);
    }

    fn udp_bind(&mut self, addr: SocketAddr) -> IoResult<UdpId> {
        let socket = UdpSocket::bind(to_std_addr(addr)).map_err(map_io_err)?;
        socket.set_nonblocking(true).map_err(map_io_err)?;
        let id = UdpId(self.alloc_id());
        self.udp_sockets.insert(id, socket);
        Ok(id)
    }

    fn udp_local_addr(&self, socket: UdpId) -> IoResult<SocketAddr> {
        let s = self
            .udp_sockets
            .get(&socket)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown UDP socket"))?;
        from_std_addr(s.local_addr().map_err(map_io_err)?)
    }

    fn udp_send_to(&mut self, socket: UdpId, data: &[u8], to: SocketAddr) -> IoResult<usize> {
        let s = self
            .udp_sockets
            .get(&socket)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown UDP socket"))?;
        s.send_to(data, to_std_addr(to)).map_err(map_io_err)
    }

    fn udp_recv_from(&mut self, socket: UdpId, buf: &mut [u8]) -> IoResult<(usize, SocketAddr)> {
        let s = self
            .udp_sockets
            .get(&socket)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown UDP socket"))?;
        let (n, peer) = s.recv_from(buf).map_err(map_io_err)?;
        Ok((n, from_std_addr(peer)?))
    }

    fn udp_close(&mut self, socket: UdpId) {
        self.udp_sockets.remove(&socket);
    }

    fn dns_resolve(&mut self, host: &str) -> IoResult<Vec<[u8; 4]>> {
        let addrs = (host, 0u16).to_socket_addrs().map_err(map_io_err)?;
        let mut out: Vec<[u8; 4]> = addrs
            .filter_map(|a| match a {
                std::net::SocketAddr::V4(v4) => Some(v4.ip().octets()),
                std::net::SocketAddr::V6(_) => None,
            })
            .collect();
        out.sort();
        out.dedup();
        if out.is_empty() {
            return Err(IoError::new(
                IoErrorKind::NotFound,
                format!("no IPv4 record for {host}"),
            ));
        }
        Ok(out)
    }
}

/// Real OS monotonic & wall clock with deadline timer registration.
pub struct OsClock {
    last_ns: u64,
    timers: BTreeMap<u64, Vec<TimerId>>,
    next_timer: u64,
}

impl Default for OsClock {
    fn default() -> Self {
        Self::new()
    }
}

impl OsClock {
    /// Creates a monotonic OS clock sharing the process-wide `slime_io::monotonic_now_ns` epoch.
    pub fn new() -> Self {
        Self {
            last_ns: crate::monotonic_now_ns(),
            timers: BTreeMap::new(),
            next_timer: 1,
        }
    }
}

impl ClockCap for OsClock {
    fn now_ns(&mut self) -> u64 {
        crate::monotonic_now_ns()
    }

    fn unix_ms(&mut self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    fn delta_secs(&mut self) -> f64 {
        let now = self.now_ns();
        let dt = now.saturating_sub(self.last_ns);
        self.last_ns = now;
        (dt as f64) * 1e-9
    }

    fn sleep_until_ns(&mut self, deadline_ns: u64) -> TimerId {
        let id = TimerId(self.next_timer);
        self.next_timer += 1;
        self.timers.entry(deadline_ns).or_default().push(id);
        id
    }

    fn poll_ready_timers(&mut self) -> Vec<TimerId> {
        let now = self.now_ns();
        let due_keys: Vec<u64> = self.timers.range(..=now).map(|(&k, _)| k).collect();
        let mut ready = Vec::new();
        for k in due_keys {
            if let Some(ids) = self.timers.remove(&k) {
                ready.extend(ids);
            }
        }
        ready
    }
}

/// Real OS environment provider.
#[derive(Default)]
pub struct OsEnv;

impl EnvCap for OsEnv {
    fn get_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    fn list_vars(&self) -> Vec<(String, String)> {
        let mut vars: Vec<(String, String)> = std::env::vars().collect();
        vars.sort_by(|a, b| a.0.cmp(&b.0));
        vars
    }
}

/// Real OS command-line arguments provider.
#[derive(Default)]
pub struct OsArgs;

impl ArgsCap for OsArgs {
    fn args(&self) -> Vec<String> {
        std::env::args().collect()
    }
}

/// Real OS subprocess provider.
#[derive(Default)]
pub struct OsProcess;

impl ProcessCap for OsProcess {
    fn run(&mut self, program: &str, args: &[&str], stdin_data: &[u8]) -> IoResult<ProcessOutput> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(map_io_err)?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(stdin_data).map_err(map_io_err)?;
        }
        let output = child.wait_with_output().map_err(map_io_err)?;
        Ok(ProcessOutput {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}
