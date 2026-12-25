//! Real OS capability providers (`Fs.Os`, `Net.Os`, `Clock.Os`, `Env.Os`, `Args.Os`,
//! `Console.Os`, `Process.Os`) implemented in pure safe Rust (`#![forbid(unsafe_code)]`).

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::{
    fnv1a64, ArgsCap, ClockCap, ConsoleCap, EnvCap, FsCap, FsMetaToken, IoError, IoErrorKind,
    IoResult, ListenerId, NetCap, ProcessCap, ProcessOutput, SocketAddr, StreamId, TimerId, UdpId,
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

/// Real OS non-blocking TCP/UDP/DNS provider.
#[derive(Default)]
pub struct OsNet {
    listeners: BTreeMap<ListenerId, TcpListener>,
    streams: BTreeMap<StreamId, TcpStream>,
    udp_sockets: BTreeMap<UdpId, UdpSocket>,
    next_id: u64,
}

impl OsNet {
    /// Creates a new OS network provider.
    pub fn new() -> Self {
        Self {
            next_id: 1,
            ..Self::default()
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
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
    origin: Instant,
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
    /// Creates a monotonic OS clock anchored at `Instant::now()`.
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            last_ns: 0,
            timers: BTreeMap::new(),
            next_timer: 1,
        }
    }
}

impl ClockCap for OsClock {
    fn now_ns(&mut self) -> u64 {
        self.origin.elapsed().as_nanos() as u64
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
