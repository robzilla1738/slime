//! Unified capability I/O traits and types for OS non-blocking and zero-syscall
//! deterministic in-memory providers (`T11` Phase A).
//!
//! Pure safe Rust (`#![forbid(unsafe_code)]`) with zero external dependencies.

pub mod memory;
pub mod os;
pub mod random;
pub mod recorded;

use std::fmt;

/// Portable FNV-1a 64-bit hash shared byte-for-byte with `runtime/slime-rt-io`.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

/// Standardized capability I/O error kind shared between Rust and C11 runtimes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum IoErrorKind {
    /// Entry or path does not exist.
    NotFound = 1,
    /// Entry already exists.
    AlreadyExists = 2,
    /// Permission denied.
    PermissionDenied = 3,
    /// Non-blocking operation would block; retry on reactor readiness.
    WouldBlock = 4,
    /// Peer refused connection.
    ConnectionRefused = 5,
    /// Peer reset or closed connection.
    ConnectionReset = 6,
    /// Disk full (`ENOSPC` / fault injection).
    NoSpace = 7,
    /// Generic hardware/filesystem I/O failure (`EIO` / fault injection).
    Io = 8,
    /// Invalid argument or malformed address/path.
    InvalidInput = 9,
    /// Operation unsupported by provider or platform.
    NotSupported = 10,
    /// Timed out waiting for readiness.
    TimedOut = 11,
    /// Unclassified error.
    Other = 255,
}

/// Error returned by any capability provider operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IoError {
    /// Machine-readable error kind.
    pub kind: IoErrorKind,
    /// Human-readable error message.
    pub message: String,
}

impl IoError {
    /// Constructs a new [`IoError`].
    pub fn new(kind: IoErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for IoError {}

/// Convenience result alias for capability I/O operations.
pub type IoResult<T> = Result<T, IoError>;

/// Hot-path filesystem metadata token logged by `.slimerun` instead of hashing
/// warm-cache file bodies synchronously (per T04 findings).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FsMetaToken {
    /// FNV-1a 64-bit hash of the canonical path string.
    pub path_hash: u64,
    /// Combined device/inode identifier (`0` if unavailable).
    pub dev_inode: u64,
    /// File length in bytes.
    pub size: u64,
    /// Last modification timestamp in nanoseconds since Unix epoch.
    pub mtime_ns: u64,
}

/// IPv4 socket address shared identically across OS and loopback providers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SocketAddr {
    /// IPv4 octets.
    pub ip: [u8; 4],
    /// TCP or UDP port in host byte order.
    pub port: u16,
}

impl SocketAddr {
    /// Creates an IPv4 socket address.
    pub const fn new(ip: [u8; 4], port: u16) -> Self {
        Self { ip, port }
    }

    /// Loopback IPv4 address (`127.0.0.1:port`).
    pub const fn loopback(port: u16) -> Self {
        Self {
            ip: [127, 0, 0, 1],
            port,
        }
    }
}

/// Opaque TCP listener handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ListenerId(pub u64);

/// Opaque TCP stream handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamId(pub u64);

/// Opaque UDP socket handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UdpId(pub u64);

/// Opaque monotonic timer registration handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerId(pub u64);

/// Captured output of a spawned process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessOutput {
    /// Process exit status (`0` on success).
    pub exit_code: i32,
    /// Standard output bytes.
    pub stdout: Vec<u8>,
    /// Standard error bytes.
    pub stderr: Vec<u8>,
}

/// Capability category tag for flight-recorder boundary hooks (`T14` / `T16`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum CapKind {
    /// `Console` capability.
    Console = 1,
    /// `Fs` capability.
    Fs = 2,
    /// `Net` capability.
    Net = 3,
    /// `Clock` capability.
    Clock = 4,
    /// `Random` capability.
    Random = 5,
    /// `Env` capability.
    Env = 6,
    /// `Args` capability.
    Args = 7,
    /// `Process` capability.
    Process = 8,
}

/// Boundary event passed to [`CapRecordSink`] without allocating on the hot path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordEvent {
    /// Capability category.
    pub cap: CapKind,
    /// Capability-specific operation code.
    pub op: u16,
    /// Canonical argument hash.
    pub arg_hash: u64,
    /// Outcome code (`0` = ok, nonzero = `IoErrorKind` discriminant).
    pub status: u16,
    /// Optional metadata token for `Fs` operations.
    pub meta: Option<FsMetaToken>,
    /// Optional scalar return summary (bytes transferred, timer id, random word, etc.).
    pub value: u64,
}

/// Optional zero-allocation flight-recorder sink for T14 `.slimerun` integration.
pub trait CapRecordSink {
    /// Records one completed capability boundary call.
    fn record(&mut self, event: RecordEvent);
}

/// Standard output/error capability.
pub trait ConsoleCap {
    /// Writes bytes to stdout.
    fn write_stdout(&mut self, data: &[u8]) -> IoResult<()>;
    /// Writes bytes to stderr.
    fn write_stderr(&mut self, data: &[u8]) -> IoResult<()>;
}

/// Filesystem capability (with atomic rename, explicit sync, sorted `read_dir`, and metadata tokens).
pub trait FsCap {
    /// Reads full file contents.
    fn read(&mut self, path: &str) -> IoResult<Vec<u8>>;
    /// Replaces or creates `path` with `data`.
    fn write(&mut self, path: &str, data: &[u8]) -> IoResult<()>;
    /// Appends `data` to `path`, creating it if absent.
    fn append(&mut self, path: &str, data: &[u8]) -> IoResult<()>;
    /// Atomically renames `from` to `to`.
    fn rename(&mut self, from: &str, to: &str) -> IoResult<()>;
    /// Flushes durable state for `path` (commits pending writes on `Fs.Memory`).
    fn sync(&mut self, path: &str) -> IoResult<()>;
    /// Removes file or empty directory at `path`.
    fn remove(&mut self, path: &str) -> IoResult<()>;
    /// Creates directory and missing parents.
    fn mkdir_all(&mut self, path: &str) -> IoResult<()>;
    /// Returns direct child entry names sorted lexicographically.
    fn read_dir(&mut self, path: &str) -> IoResult<Vec<String>>;
    /// Returns hot-path metadata token without reading file contents.
    fn stat(&mut self, path: &str) -> IoResult<FsMetaToken>;
}

/// Non-blocking TCP, UDP, and DNS capability.
pub trait NetCap {
    /// Opens a non-blocking TCP listener at `addr`.
    fn tcp_listen(&mut self, addr: SocketAddr) -> IoResult<ListenerId>;
    /// Returns the bound local address of `listener` (useful for port `0`).
    fn tcp_local_addr(&self, listener: ListenerId) -> IoResult<SocketAddr>;
    /// Accepts a pending TCP connection or returns `IoErrorKind::WouldBlock`.
    fn tcp_accept(&mut self, listener: ListenerId) -> IoResult<(StreamId, SocketAddr)>;
    /// Initiates a TCP connection to `addr`.
    fn tcp_connect(&mut self, addr: SocketAddr) -> IoResult<StreamId>;
    /// Reads available bytes into `buf` or returns `IoErrorKind::WouldBlock`.
    fn tcp_read(&mut self, stream: StreamId, buf: &mut [u8]) -> IoResult<usize>;
    /// Writes bytes from `buf` or returns `IoErrorKind::WouldBlock`.
    fn tcp_write(&mut self, stream: StreamId, buf: &[u8]) -> IoResult<usize>;
    /// Closes a TCP stream.
    fn tcp_close(&mut self, stream: StreamId);
    /// Closes a TCP listener.
    fn listener_close(&mut self, listener: ListenerId);
    /// Binds a non-blocking UDP socket at `addr`.
    fn udp_bind(&mut self, addr: SocketAddr) -> IoResult<UdpId>;
    /// Returns the bound local address of a UDP socket.
    fn udp_local_addr(&self, socket: UdpId) -> IoResult<SocketAddr>;
    /// Sends a UDP datagram to `to`.
    fn udp_send_to(&mut self, socket: UdpId, data: &[u8], to: SocketAddr) -> IoResult<usize>;
    /// Receives a UDP datagram or returns `IoErrorKind::WouldBlock`.
    fn udp_recv_from(&mut self, socket: UdpId, buf: &mut [u8]) -> IoResult<(usize, SocketAddr)>;
    /// Closes a UDP socket.
    fn udp_close(&mut self, socket: UdpId);
    /// Resolves `host` to deterministic sorted IPv4 addresses.
    fn dns_resolve(&mut self, host: &str) -> IoResult<Vec<[u8; 4]>>;
}

/// Monotonic & wall-clock timer capability.
pub trait ClockCap {
    /// Monotonic nanoseconds since clock epoch.
    fn now_ns(&mut self) -> u64;
    /// Unix timestamp in milliseconds.
    fn unix_ms(&mut self) -> u64;
    /// Seconds elapsed since previous `delta_secs` call.
    fn delta_secs(&mut self) -> f64;
    /// Registers a timer firing at or after `deadline_ns`.
    fn sleep_until_ns(&mut self, deadline_ns: u64) -> TimerId;
    /// Returns IDs of all timers whose deadlines have passed in deadline order.
    fn poll_ready_timers(&mut self) -> Vec<TimerId>;
}

/// Randomness capability (OS entropy or portable deterministic `SeededRandom`).
pub trait RandomCap {
    /// Returns next 64-bit random integer.
    fn next_u64(&mut self) -> u64;
    /// Returns uniform `f64` in `[0.0, 1.0)`.
    fn next_f64(&mut self) -> f64;
    /// Fills `dst` with random bytes.
    fn fill_bytes(&mut self, dst: &mut [u8]);
}

/// Environment variable capability.
pub trait EnvCap {
    /// Looks up environment variable `key`.
    fn get_var(&self, key: &str) -> Option<String>;
    /// Returns all `(key, value)` pairs sorted by key.
    fn list_vars(&self) -> Vec<(String, String)>;
}

/// Command-line arguments capability.
pub trait ArgsCap {
    /// Returns process command-line arguments.
    fn args(&self) -> Vec<String>;
}

/// Subprocess execution capability.
pub trait ProcessCap {
    /// Runs `program` with `args` and optional `stdin_data`.
    fn run(&mut self, program: &str, args: &[&str], stdin_data: &[u8]) -> IoResult<ProcessOutput>;
}
