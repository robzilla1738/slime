//! Real OS capability providers (`Fs.Os`, `Net.Os`, `Clock.Os`, `Env.Os`, `Args.Os`,
//! `Console.Os`, `Process.Os`) implemented in pure safe Rust (`#![forbid(unsafe_code)]`).

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{
    IpAddr, Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream, ToSocketAddrs, UdpSocket,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{
    fnv1a64, is_forbidden_resolved_ip, normalize_hostname, parse_host_ip_literal, parse_ip_port,
    ready, resolve_os_rooted_path, AdmissionBudget, ArgsCap, CancelToken, ClockCap,
    ConnectionLease, ConsoleCap, Deadline, EnvCap, FileHandle, FileMeta, FsCap, FsGrant,
    FsHandleCap, FsMetaToken, HandleTable, IoError, IoErrorKind, IoResult, ListenerHandle,
    ListenerId, NetCap, NetGrant, NetHandleCap, OpenMode, ProcessCap, ProcessOutput, SocketAddr,
    StreamHandle, StreamId, TimerId, TransportKind, UdpId, WorkerLease,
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
        std::net::SocketAddr::V6(v6) => {
            let ip = v6.ip().to_ipv4_mapped().map_or([0; 4], |v4| v4.octets());
            Ok(SocketAddr::new(ip, v6.port()))
        }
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
        // FlushFileBuffers requires a write-capable handle on Windows; on Unix
        // fsync on a read-only descriptor is valid and must not require write
        // permission.
        #[cfg(windows)]
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(map_io_err)?;
        #[cfg(not(windows))]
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
        #[cfg(windows)]
        {
            // Windows opens directories through backup semantics, which safe
            // std::fs does not expose; NTFS journals directory updates itself,
            // so validate the directory target and report success.
            let meta = fs::metadata(&resolved).map_err(map_io_err)?;
            if !meta.is_dir() {
                return Err(IoError::new(IoErrorKind::InvalidInput, "not a directory"));
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let dir = File::open(resolved).map_err(map_io_err)?;
            dir.sync_all().map_err(map_io_err)
        }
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
    admission: Option<AdmissionBudget>,
    listeners: BTreeMap<ListenerId, (TcpListener, Option<ConnectionLease>)>,
    streams: BTreeMap<StreamId, (TcpStream, Option<ConnectionLease>)>,
    udp_sockets: BTreeMap<UdpId, (UdpSocket, Option<ConnectionLease>)>,
    listener_handles: HandleTable<OsListenerEntry>,
    stream_handles: HandleTable<OsStreamEntry>,
    next_id: u64,
}

struct OsListenerEntry {
    listener: TcpListener,
    _lease: Option<ConnectionLease>,
}

struct OsStreamEntry {
    stream: TcpStream,
    write_closed: bool,
    _lease: Option<ConnectionLease>,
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
            admission: None,
            listeners: BTreeMap::new(),
            streams: BTreeMap::new(),
            udp_sockets: BTreeMap::new(),
            listener_handles: HandleTable::new(max_conns),
            stream_handles: HandleTable::new(max_conns),
            next_id: 1,
        }
    }

    /// Creates an OS network provider sharing `budget` across TCP, UDP, and DNS workers.
    /// Reservations remain capped by `grant.max_connections`.
    pub fn with_grant_and_budget(grant: NetGrant, budget: AdmissionBudget) -> Self {
        let mut net = Self::with_grant(grant);
        net.admission = Some(budget);
        net
    }

    /// Returns the shared admission budget attached to this provider, if any.
    pub fn budget(&self) -> Option<&AdmissionBudget> {
        self.admission.as_ref()
    }

    fn reserve_conn(&self, kind: TransportKind) -> IoResult<Option<ConnectionLease>> {
        let Some(budget) = &self.admission else {
            return Ok(None);
        };
        budget
            .try_reserve_connection_capped(kind, self.grant.max_connections)
            .map(Some)
            .map_err(|e| IoError::new(IoErrorKind::LimitExceeded, e.to_string()))
    }

    fn reserve_worker(&self) -> IoResult<Option<WorkerLease>> {
        let Some(budget) = &self.admission else {
            return Ok(None);
        };
        budget
            .try_reserve_worker()
            .map(Some)
            .map_err(|e| IoError::new(IoErrorKind::LimitExceeded, e.to_string()))
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn connect_std_addrs(
        &mut self,
        addrs: &[std::net::SocketAddr],
        deadline: Deadline,
        clock: &mut impl ClockCap,
        lease: Option<ConnectionLease>,
    ) -> IoResult<StreamHandle> {
        let mut last_err = IoError::new(IoErrorKind::NotFound, "no resolved addresses");
        for &target in addrs {
            if deadline.is_expired(clock) {
                return Err(IoError::new(IoErrorKind::TimedOut, "deadline exceeded"));
            }
            let res = if deadline.at_ns == u64::MAX {
                TcpStream::connect(target)
            } else {
                let rem_ns = deadline.remaining_ns(clock).max(1);
                TcpStream::connect_timeout(&target, Duration::from_nanos(rem_ns))
            };
            match res {
                Ok(stream) => {
                    stream.set_nonblocking(true).map_err(map_io_err)?;
                    let _ = stream.set_nodelay(true);
                    let id = self.stream_handles.insert(OsStreamEntry {
                        stream,
                        write_closed: false,
                        _lease: lease,
                    })?;
                    return Ok(StreamHandle(id));
                }
                Err(e) => {
                    last_err = map_io_err(e);
                    if last_err.kind == IoErrorKind::TimedOut {
                        return Err(last_err);
                    }
                }
            }
        }
        Err(last_err)
    }
}

const DNS_MAX_WORKERS: usize = 4;
const DNS_MAX_QUEUE: usize = 64;

type DnsJob = Box<dyn FnOnce() + Send + 'static>;
type HostConnectOutcome = (IoResult<StreamHandle>, Option<Vec<IpAddr>>);

struct DnsPoolState {
    queue: VecDeque<DnsJob>,
    workers: usize,
    active: usize,
}

struct DnsPool {
    state: Mutex<DnsPoolState>,
    cv: Condvar,
}

fn global_dns_pool() -> &'static DnsPool {
    static POOL: OnceLock<DnsPool> = OnceLock::new();
    POOL.get_or_init(|| DnsPool {
        state: Mutex::new(DnsPoolState {
            queue: VecDeque::new(),
            workers: 0,
            active: 0,
        }),
        cv: Condvar::new(),
    })
}

impl DnsPool {
    fn submit(&'static self, job: DnsJob) -> IoResult<()> {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if st.queue.len() >= DNS_MAX_QUEUE {
            return Err(IoError::new(
                IoErrorKind::LimitExceeded,
                "DNS helper queue full",
            ));
        }
        st.queue.push_back(job);
        let want = st.queue.len() + st.active;
        if st.workers < DNS_MAX_WORKERS && st.workers < want {
            let spawned = thread::Builder::new()
                .name("slime-dns".to_owned())
                .spawn(move || {
                    struct WorkerGuard(&'static DnsPool);
                    impl Drop for WorkerGuard {
                        fn drop(&mut self) {
                            let mut guard = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                            guard.workers = guard.workers.saturating_sub(1);
                        }
                    }
                    struct ActiveGuard(&'static DnsPool);
                    impl Drop for ActiveGuard {
                        fn drop(&mut self) {
                            let mut guard = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                            guard.active = guard.active.saturating_sub(1);
                        }
                    }
                    let _worker_guard = WorkerGuard(self);
                    loop {
                        let next = {
                            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                            while guard.queue.is_empty() {
                                guard = self.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                            }
                            guard.active += 1;
                            guard.queue.pop_front()
                        };
                        let _active_guard = ActiveGuard(self);
                        if let Some(work) = next {
                            work();
                        }
                    }
                });
            if spawned.is_ok() {
                st.workers += 1;
            }
        }
        if st.workers == 0 {
            let _ = st.queue.pop_back();
            return Err(IoError::new(
                IoErrorKind::Io,
                "failed to spawn DNS helper thread",
            ));
        }
        self.cv.notify_one();
        Ok(())
    }
}

impl OsNet {
    fn finish_resolved_connect(
        &mut self,
        normalized: &str,
        port: u16,
        connect_deadline: Deadline,
        clock: &mut impl ClockCap,
        ips: Vec<IpAddr>,
        lease: Option<ConnectionLease>,
    ) -> (IoResult<StreamHandle>, Option<Vec<IpAddr>>) {
        if ips.is_empty() {
            return (
                Err(IoError::new(
                    IoErrorKind::NotFound,
                    format!("no DNS records for {normalized}"),
                )),
                Some(ips),
            );
        }
        if let Some(bad) = ips.iter().copied().find(|&ip| is_forbidden_resolved_ip(ip)) {
            return (
                Err(IoError::new(
                    IoErrorKind::PermissionDenied,
                    format!("DNS resolution for {normalized} returned forbidden address {bad}"),
                )),
                Some(ips),
            );
        }
        let targets: Vec<std::net::SocketAddr> =
            ips.iter().map(|&ip| std::net::SocketAddr::new(ip, port)).collect();
        (self.connect_std_addrs(&targets, connect_deadline, clock, lease), Some(ips))
    }

    fn prepare_host_connect(
        &mut self,
        host: &str,
        port: u16,
        deadline: Deadline,
        clock: &mut impl ClockCap,
    ) -> Result<(String, Option<ConnectionLease>), HostConnectOutcome> {
        if port == 0 || host.is_empty() || host.bytes().any(|b| b == 0) {
            return Err((
                Err(IoError::new(
                    IoErrorKind::InvalidInput,
                    "invalid host or port",
                )),
                None,
            ));
        }
        if let Some(ip) = parse_host_ip_literal(host) {
            let target = std::net::SocketAddr::new(ip, port);
            if let Err(e) = self.grant.check_connect_std(target) {
                return Err((Err(e), None));
            }
            if self.stream_handles.live_count() >= self.grant.max_connections {
                return Err((
                    Err(IoError::new(
                        IoErrorKind::LimitExceeded,
                        format!("connection limit {} reached", self.grant.max_connections),
                    )),
                    None,
                ));
            }
            let lease = match self.reserve_conn(TransportKind::Tcp) {
                Ok(l) => l,
                Err(e) => return Err((Err(e), None)),
            };
            return Err((self.connect_std_addrs(&[target], deadline, clock, lease), None));
        }
        let normalized = match normalize_hostname(host) {
            Ok(h) => h,
            Err(e) => return Err((Err(e), None)),
        };
        // Check the grant BEFORE calling the resolver so ungranted hosts leak zero DNS queries.
        if let Err(e) = self.grant.check_connect_host(&normalized, port) {
            return Err((Err(e), None));
        }
        if self.stream_handles.live_count() >= self.grant.max_connections {
            return Err((
                Err(IoError::new(
                    IoErrorKind::LimitExceeded,
                    format!("connection limit {} reached", self.grant.max_connections),
                )),
                None,
            ));
        }
        let lease = match self.reserve_conn(TransportKind::Tcp) {
            Ok(l) => l,
            Err(e) => return Err((Err(e), None)),
        };
        Ok((normalized, lease))
    }

    /// Connects to an IP literal or granted hostname using a caller-supplied resolver
    /// invoked at most once. Returns `(result, recorded_dns_ips)` so callers can log
    /// DNS lookups deterministically without re-resolving.
    pub fn connect_tcp_host_with_resolver<F>(
        &mut self,
        host: &str,
        port: u16,
        deadline: Deadline,
        clock: &mut impl ClockCap,
        resolve: F,
    ) -> (IoResult<StreamHandle>, Option<Vec<IpAddr>>)
    where
        F: FnOnce(&str, u16) -> IoResult<Vec<IpAddr>>,
    {
        let (normalized, lease) = match self.prepare_host_connect(host, port, deadline, clock) {
            Ok(pair) => pair,
            Err(done) => return done,
        };
        let ips = match resolve(&normalized, port) {
            Ok(list) => list,
            Err(e) => return (Err(e), None),
        };
        self.finish_resolved_connect(&normalized, port, deadline, clock, ips, lease)
    }

    fn deadline_after_rel(clock: &mut impl ClockCap, timeout_ns: u64) -> Deadline {
        if timeout_ns == 0 || timeout_ns == u64::MAX {
            Deadline::at_ns(timeout_ns)
        } else {
            Deadline::at_ns(clock.now_ns().saturating_add(timeout_ns))
        }
    }

    fn connect_tcp_host_phased_with_resolver<F>(
        &mut self,
        host: &str,
        port: u16,
        dns_deadline: Deadline,
        connect_timeout_ns: Option<u64>,
        clock: &mut impl ClockCap,
        resolve: F,
    ) -> (IoResult<StreamHandle>, Option<Vec<IpAddr>>)
    where
        F: FnOnce(&str, u16) -> IoResult<Vec<IpAddr>> + Send + 'static,
    {
        let ip_dl = connect_timeout_ns
            .map_or(dns_deadline, |rel| Self::deadline_after_rel(clock, rel));
        let (normalized, lease) = match self.prepare_host_connect(host, port, ip_dl, clock) {
            Ok(pair) => pair,
            Err(done) => return done,
        };
        if dns_deadline.at_ns == 0 {
            return (
                Err(IoError::new(IoErrorKind::WouldBlock, "non-blocking DNS")),
                None,
            );
        }
        let ips = if dns_deadline.at_ns == u64::MAX {
            let _worker = match self.reserve_worker() {
                Ok(w) => w,
                Err(e) => return (Err(e), None),
            };
            match resolve(&normalized, port) {
                Ok(list) => list,
                Err(e) => return (Err(e), None),
            }
        } else {
            if dns_deadline.is_expired(clock) {
                return (
                    Err(IoError::new(IoErrorKind::TimedOut, "DNS deadline exceeded")),
                    None,
                );
            }
            let worker = match self.reserve_worker() {
                Ok(w) => w,
                Err(e) => return (Err(e), None),
            };
            let rem_ns = dns_deadline.remaining_ns(clock);
            let (tx, rx) = mpsc::sync_channel(1);
            let host_owned = normalized.clone();
            if let Err(e) = global_dns_pool().submit(Box::new(move || {
                let _worker = worker;
                let res = resolve(&host_owned, port);
                let _ = tx.send(res);
            })) {
                return (Err(e), None);
            }
            match rx.recv_timeout(Duration::from_nanos(rem_ns.max(1))) {
                Ok(Ok(list)) => list,
                Ok(Err(e)) => return (Err(e), None),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return (
                        Err(IoError::new(IoErrorKind::TimedOut, "DNS deadline exceeded")),
                        None,
                    );
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return (
                        Err(IoError::new(IoErrorKind::Io, "DNS helper terminated")),
                        None,
                    );
                }
            }
        };
        let conn_dl = connect_timeout_ns
            .map_or(dns_deadline, |rel| Self::deadline_after_rel(clock, rel));
        self.finish_resolved_connect(&normalized, port, conn_dl, clock, ips, lease)
    }

    /// Same contract as `connect_tcp_host_with_resolver`, but runs finite-deadline
    /// DNS resolution on the bounded helper pool so stalled resolvers honor `deadline`.
    pub fn connect_tcp_host_with_resolver_timed<F>(
        &mut self,
        host: &str,
        port: u16,
        deadline: Deadline,
        clock: &mut impl ClockCap,
        resolve: F,
    ) -> (IoResult<StreamHandle>, Option<Vec<IpAddr>>)
    where
        F: FnOnce(&str, u16) -> IoResult<Vec<IpAddr>> + Send + 'static,
    {
        self.connect_tcp_host_phased_with_resolver(host, port, deadline, None, clock, resolve)
    }

    /// Connects via the OS resolver once with a separate post-DNS connect budget.
    pub fn connect_tcp_host_phased_recorded(
        &mut self,
        host: &str,
        port: u16,
        dns_deadline: Deadline,
        connect_timeout_ns: u64,
        clock: &mut impl ClockCap,
    ) -> (IoResult<StreamHandle>, Option<Vec<IpAddr>>) {
        self.connect_tcp_host_phased_with_resolver(
            host,
            port,
            dns_deadline,
            Some(connect_timeout_ns),
            clock,
            |h, p| {
                let addrs = (h, p).to_socket_addrs().map_err(map_io_err)?;
                let mut out = Vec::new();
                for a in addrs {
                    let ip = a.ip();
                    if !out.contains(&ip) {
                        out.push(ip);
                    }
                }
                Ok(out)
            },
        )
    }

    /// Connects via the OS resolver once, returning any DNS lookup results for recording.
    pub fn connect_tcp_host_recorded(
        &mut self,
        host: &str,
        port: u16,
        deadline: Deadline,
        clock: &mut impl ClockCap,
    ) -> (IoResult<StreamHandle>, Option<Vec<IpAddr>>) {
        self.connect_tcp_host_with_resolver_timed(host, port, deadline, clock, |h, p| {
            let addrs = (h, p).to_socket_addrs().map_err(map_io_err)?;
            let mut out = Vec::new();
            for a in addrs {
                let ip = a.ip();
                if !out.contains(&ip) {
                    out.push(ip);
                }
            }
            Ok(out)
        })
    }

    /// Resolves a granted hostname or loopback IPv4 literal once to an IPv4 `SocketAddr` with port 0.
    pub fn resolve_host(&self, host: &str) -> IoResult<SocketAddr> {
        if host.is_empty() || host.bytes().any(|b| b == 0) {
            return Err(IoError::new(IoErrorKind::InvalidInput, "invalid host"));
        }
        if let Some(ip) = parse_host_ip_literal(host) {
            if !self.grant.allows_resolve_ip(ip) {
                return Err(IoError::new(IoErrorKind::PermissionDenied, format!("resolve denied for {host}")));
            }
            return match ip {
                IpAddr::V4(v4) => Ok(SocketAddr::new(v4.octets(), 0)),
                IpAddr::V6(_) => Err(IoError::new(IoErrorKind::NotSupported, "IPv6 SockAddr unsupported")),
            };
        }
        let norm = normalize_hostname(host)?;
        if norm == "localhost" {
            let v4 = std::net::Ipv4Addr::LOCALHOST;
            if self.grant.allows_resolve_ip(IpAddr::V4(v4)) || self.grant.allows_resolve_host(&norm) {
                return Ok(SocketAddr::new(v4.octets(), 0));
            }
            return Err(IoError::new(IoErrorKind::PermissionDenied, "resolve denied for localhost"));
        }
        if !self.grant.allows_resolve_host(&norm) {
            return Err(IoError::new(IoErrorKind::PermissionDenied, format!("resolve denied for {norm}")));
        }
        let addrs = (norm.as_str(), 0u16).to_socket_addrs().map_err(map_io_err)?;
        for a in addrs {
            if let IpAddr::V4(v4) = a.ip() {
                if !is_forbidden_resolved_ip(IpAddr::V4(v4)) {
                    return Ok(SocketAddr::new(v4.octets(), 0));
                }
            }
        }
        Err(IoError::new(IoErrorKind::NotFound, format!("no allowed IPv4 address for {norm}")))
    }
}

impl NetHandleCap for OsNet {
    fn bind_tcp(&mut self, addr: SocketAddr) -> IoResult<ListenerHandle> {
        self.grant.check_bind(addr)?;
        let lease = self.reserve_conn(TransportKind::Tcp)?;
        let listener = TcpListener::bind(to_std_addr(addr)).map_err(map_io_err)?;
        listener.set_nonblocking(true).map_err(map_io_err)?;
        let id = self.listener_handles.insert(OsListenerEntry {
            listener,
            _lease: lease,
        })?;
        Ok(ListenerHandle(id))
    }

    fn bind_tcp_addr(&mut self, addr: &str) -> IoResult<ListenerHandle> {
        let parsed = parse_ip_port(addr)?;
        self.grant.check_listen_std(parsed)?;
        let lease = self.reserve_conn(TransportKind::Tcp)?;
        let listener = TcpListener::bind(parsed).map_err(map_io_err)?;
        listener.set_nonblocking(true).map_err(map_io_err)?;
        let id = self.listener_handles.insert(OsListenerEntry {
            listener,
            _lease: lease,
        })?;
        Ok(ListenerHandle(id))
    }

    fn listener_local_addr(&self, listener: ListenerHandle) -> IoResult<SocketAddr> {
        let entry = self.listener_handles.get(listener.0)?;
        from_std_addr(entry.listener.local_addr().map_err(map_io_err)?)
    }

    fn stream_peer_addr(&self, stream: StreamHandle) -> IoResult<SocketAddr> {
        let entry = self.stream_handles.get(stream.0)?;
        from_std_addr(entry.stream.peer_addr().map_err(map_io_err)?)
    }

    fn accept_tcp(&mut self, listener: ListenerHandle) -> IoResult<(StreamHandle, SocketAddr)> {
        if self.stream_handles.live_count() >= self.grant.max_connections {
            return Err(IoError::new(
                IoErrorKind::LimitExceeded,
                format!("connection limit {} reached", self.grant.max_connections),
            ));
        }
        let lease = self.reserve_conn(TransportKind::Tcp)?;
        let entry = self.listener_handles.get(listener.0)?;
        let (stream, peer) = entry.listener.accept().map_err(map_io_err)?;
        stream.set_nonblocking(true).map_err(map_io_err)?;
        let _ = stream.set_nodelay(true);
        let id = self.stream_handles.insert(OsStreamEntry {
            stream,
            write_closed: false,
            _lease: lease,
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
        let lease = self.reserve_conn(TransportKind::Tcp)?;
        let stream = TcpStream::connect(to_std_addr(addr)).map_err(map_io_err)?;
        stream.set_nonblocking(true).map_err(map_io_err)?;
        let _ = stream.set_nodelay(true);
        let id = self.stream_handles.insert(OsStreamEntry {
            stream,
            write_closed: false,
            _lease: lease,
        })?;
        Ok(StreamHandle(id))
    }

    fn connect_tcp_host(
        &mut self,
        host: &str,
        port: u16,
        deadline: Deadline,
        clock: &mut impl ClockCap,
    ) -> IoResult<StreamHandle> {
        self.connect_tcp_host_recorded(host, port, deadline, clock).0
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
        drop(entry);
        Ok(())
    }

    fn close_listener(&mut self, listener: ListenerHandle) -> IoResult<()> {
        let entry = self.listener_handles.remove(listener.0)?;
        drop(entry);
        Ok(())
    }

    fn live_net_handles(&self) -> (usize, usize) {
        (
            self.listener_handles.live_count(),
            self.stream_handles.live_count(),
        )
    }

    #[cfg(unix)]
    fn poll_fd_listener(&self, listener: ListenerHandle) -> Option<i32> {
        use std::os::unix::io::AsRawFd;
        self.listener_handles.get(listener.0).ok().map(|e| e.listener.as_raw_fd())
    }

    #[cfg(unix)]
    fn poll_fd_stream(&self, stream: StreamHandle, _write: bool) -> Option<i32> {
        use std::os::unix::io::AsRawFd;
        self.stream_handles.get(stream.0).ok().map(|e| e.stream.as_raw_fd())
    }
}

impl NetCap for OsNet {
    fn tcp_listen(&mut self, addr: SocketAddr) -> IoResult<ListenerId> {
        let lease = self.reserve_conn(TransportKind::Tcp)?;
        let listener = TcpListener::bind(to_std_addr(addr)).map_err(map_io_err)?;
        listener.set_nonblocking(true).map_err(map_io_err)?;
        let id = ListenerId(self.alloc_id());
        self.listeners.insert(id, (listener, lease));
        Ok(id)
    }

    fn tcp_local_addr(&self, listener: ListenerId) -> IoResult<SocketAddr> {
        let (l, _) = self
            .listeners
            .get(&listener)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown listener"))?;
        from_std_addr(l.local_addr().map_err(map_io_err)?)
    }

    fn tcp_accept(&mut self, listener: ListenerId) -> IoResult<(StreamId, SocketAddr)> {
        let lease = self.reserve_conn(TransportKind::Tcp)?;
        let (l, _) = self
            .listeners
            .get(&listener)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown listener"))?;
        let (stream, peer) = l.accept().map_err(map_io_err)?;
        stream.set_nonblocking(true).map_err(map_io_err)?;
        let id = StreamId(self.alloc_id());
        self.streams.insert(id, (stream, lease));
        Ok((id, from_std_addr(peer)?))
    }

    fn tcp_connect(&mut self, addr: SocketAddr) -> IoResult<StreamId> {
        let lease = self.reserve_conn(TransportKind::Tcp)?;
        let stream = TcpStream::connect(to_std_addr(addr)).map_err(map_io_err)?;
        stream.set_nonblocking(true).map_err(map_io_err)?;
        let id = StreamId(self.alloc_id());
        self.streams.insert(id, (stream, lease));
        Ok(id)
    }

    fn tcp_read(&mut self, stream: StreamId, buf: &mut [u8]) -> IoResult<usize> {
        let (s, _) = self
            .streams
            .get_mut(&stream)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown stream"))?;
        s.read(buf).map_err(map_io_err)
    }

    fn tcp_write(&mut self, stream: StreamId, buf: &[u8]) -> IoResult<usize> {
        let (s, _) = self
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
        let lease = self.reserve_conn(TransportKind::Udp)?;
        let socket = UdpSocket::bind(to_std_addr(addr)).map_err(map_io_err)?;
        socket.set_nonblocking(true).map_err(map_io_err)?;
        let id = UdpId(self.alloc_id());
        self.udp_sockets.insert(id, (socket, lease));
        Ok(id)
    }

    fn udp_local_addr(&self, socket: UdpId) -> IoResult<SocketAddr> {
        let (s, _) = self
            .udp_sockets
            .get(&socket)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown UDP socket"))?;
        from_std_addr(s.local_addr().map_err(map_io_err)?)
    }

    fn udp_send_to(&mut self, socket: UdpId, data: &[u8], to: SocketAddr) -> IoResult<usize> {
        let (s, _) = self
            .udp_sockets
            .get(&socket)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, "unknown UDP socket"))?;
        s.send_to(data, to_std_addr(to)).map_err(map_io_err)
    }

    fn udp_recv_from(&mut self, socket: UdpId, buf: &mut [u8]) -> IoResult<(usize, SocketAddr)> {
        let (s, _) = self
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
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (out_bytes, err_bytes) = std::thread::scope(|s| {
            let writer = s.spawn(move || {
                if let Some(mut pipe) = stdin {
                    if !stdin_data.is_empty() {
                        // A child may exit before draining stdin; let exit status and stderr stand.
                        if let Err(err) = pipe.write_all(stdin_data) {
                            if err.kind() != io::ErrorKind::BrokenPipe {
                                return Err(err);
                            }
                        }
                    }
                }
                Ok(())
            });
            let out_reader = s.spawn(move || -> io::Result<Vec<u8>> {
                let mut buf = Vec::new();
                if let Some(mut pipe) = stdout {
                    pipe.read_to_end(&mut buf)?;
                }
                Ok(buf)
            });
            let err_reader = s.spawn(move || -> io::Result<Vec<u8>> {
                let mut buf = Vec::new();
                if let Some(mut pipe) = stderr {
                    pipe.read_to_end(&mut buf)?;
                }
                Ok(buf)
            });
            let write_res = writer
                .join()
                .map_err(|_| IoError::new(IoErrorKind::Io, "stdin writer panicked"))?;
            let out = out_reader
                .join()
                .map_err(|_| IoError::new(IoErrorKind::Io, "stdout reader panicked"))?
                .map_err(map_io_err)?;
            let err = err_reader
                .join()
                .map_err(|_| IoError::new(IoErrorKind::Io, "stderr reader panicked"))?
                .map_err(map_io_err)?;
            write_res.map_err(map_io_err)?;
            Ok::<_, IoError>((out, err))
        })?;
        let status = child.wait().map_err(map_io_err)?;
        Ok(ProcessOutput {
            exit_code: status.code().unwrap_or(-1),
            stdout: out_bytes,
            stderr: err_bytes,
        })
    }
}
