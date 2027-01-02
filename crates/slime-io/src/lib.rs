//! Unified capability I/O traits and types for OS non-blocking, zero-syscall
//! deterministic in-memory, and recorded providers (`T11` / `v0.0.7`).
//!
//! Pure safe Rust (`#![forbid(unsafe_code)]`) with zero external dependencies.
//! IDs, error codes, handle encoding, and trace op codes match `contracts/v007_ops.toml`.

pub mod admission;
pub mod grant;
pub mod handle;
pub mod lifecycle;
pub mod memory;
pub mod os;
pub mod random;
pub mod recorded;

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub use admission::{
    AdmissionBudget, AdmissionSnapshot, ConnectionLease, TransportKind, WorkerLease,
};
pub use grant::{
    is_forbidden_resolved_ip, normalize_hostname, parse_host_ip_literal, parse_ip_port,
    resolve_os_rooted_path, validate_rooted_relative, FsGrant, HostPattern, NetGrant, NetRule,
    PortSpec,
};
pub use handle::{HandleId, HandleTable};

/// Process-wide monotonic clock in nanoseconds (`monotonic_abs_ns`), shared across
/// `slime-io::OsClock` and `slime-tasks::monotonic_now_ns` so deadlines compose cleanly.
pub fn monotonic_now_ns() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static MONO_EPOCH: OnceLock<Instant> = OnceLock::new();
    let epoch = MONO_EPOCH.get_or_init(Instant::now);
    u64::try_from(epoch.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Portable FNV-1a 64-bit hash shared byte-for-byte with `runtime/slime-rt-io`.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

/// Standardized capability I/O error kind shared between Rust, C11, and `contracts/v007_ops.toml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum IoErrorKind {
    /// Entry or path does not exist.
    NotFound = 1,
    /// Entry already exists.
    AlreadyExists = 2,
    /// Permission denied or missing capability grant.
    PermissionDenied = 3,
    /// Non-blocking operation would block; retry on reactor readiness.
    WouldBlock = 4,
    /// Peer refused connection.
    ConnectionRefused = 5,
    /// Peer reset or closed connection.
    ConnectionReset = 6,
    /// Disk full (`ENOSPC` / fault injection).
    NoSpace = 7,
    /// Generic hardware/filesystem I/O failure (`EIO` / `EINTR` / fault injection).
    Io = 8,
    /// Invalid argument or malformed address/path.
    InvalidInput = 9,
    /// Operation unsupported by provider or platform.
    NotSupported = 10,
    /// Timed out waiting for readiness or deadline expiry.
    TimedOut = 11,
    /// Operation cancelled before completion.
    Cancelled = 12,
    /// Clean end-of-file / peer write shutdown.
    Eof = 13,
    /// Connection, handle, or buffer limit exceeded.
    LimitExceeded = 14,
    /// Handle or peer direction is already closed.
    Closed = 15,
    /// Closed, forged, or mismatched logical handle generation.
    StaleHandle = 16,
    /// Path escaped rooted filesystem grant via `..`, absolute path, or symlink.
    PathEscape = 17,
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

/// Rich file metadata returned by handle/rooted `Fs` operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileMeta {
    /// Compact trace metadata token.
    pub token: FsMetaToken,
    /// True if entry is a directory.
    pub is_dir: bool,
    /// True if entry is a symbolic link.
    pub is_symlink: bool,
}

/// File open options for [`FsHandleCap::open_file`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenMode {
    /// Open for reading.
    pub read: bool,
    /// Open for writing.
    pub write: bool,
    /// Create file if absent.
    pub create: bool,
    /// Truncate existing file to 0 bytes on open.
    pub truncate: bool,
    /// Position writes at end of file.
    pub append: bool,
}

impl OpenMode {
    /// Bitmask value matching `slime_io_v1_fs_open` mode flags.
    pub const FLAG_READ: u32 = 1 << 0;
    /// Write mode flag.
    pub const FLAG_WRITE: u32 = 1 << 1;
    /// Create-if-missing flag.
    pub const FLAG_CREATE: u32 = 1 << 2;
    /// Truncate flag.
    pub const FLAG_TRUNCATE: u32 = 1 << 3;
    /// Append flag.
    pub const FLAG_APPEND: u32 = 1 << 4;

    /// Read-only open mode.
    pub const fn read_only() -> Self {
        Self {
            read: true,
            write: false,
            create: false,
            truncate: false,
            append: false,
        }
    }

    /// Read-write create-and-truncate mode.
    pub const fn create_rw() -> Self {
        Self {
            read: true,
            write: true,
            create: true,
            truncate: true,
            append: false,
        }
    }

    /// Decodes a `slime_io_v1_fs_open` bitmask.
    pub const fn from_bits(bits: u32) -> Self {
        Self {
            read: (bits & Self::FLAG_READ) != 0,
            write: (bits & Self::FLAG_WRITE) != 0,
            create: (bits & Self::FLAG_CREATE) != 0,
            truncate: (bits & Self::FLAG_TRUNCATE) != 0,
            append: (bits & Self::FLAG_APPEND) != 0,
        }
    }

    /// Encodes this open mode into a `slime_io_v1_fs_open` bitmask.
    pub const fn to_bits(self) -> u32 {
        (if self.read { Self::FLAG_READ } else { 0 })
            | (if self.write { Self::FLAG_WRITE } else { 0 })
            | (if self.create { Self::FLAG_CREATE } else { 0 })
            | (if self.truncate { Self::FLAG_TRUNCATE } else { 0 })
            | (if self.append { Self::FLAG_APPEND } else { 0 })
    }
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

/// Opaque legacy TCP listener handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ListenerId(pub u64);

/// Opaque legacy TCP stream handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamId(pub u64);

/// Opaque UDP socket handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UdpId(pub u64);

/// Opaque monotonic timer registration handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerId(pub u64);

/// Generation-counted logical open file handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileHandle(pub HandleId);

/// Generation-counted logical TCP listener handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ListenerHandle(pub HandleId);

/// Generation-counted logical TCP stream handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamHandle(pub HandleId);

/// Readiness bitflags matching `contracts/v007_ops.toml` (`types.ReadyFlags`).
pub mod ready {
    /// Readable or pending connection ready.
    pub const READ: u32 = 1;
    /// Writable without blocking.
    pub const WRITE: u32 = 2;
    /// Socket error condition (e.g. RST).
    pub const ERROR: u32 = 4;
    /// Peer closed write side (EOF/HUP).
    pub const HUP: u32 = 8;
    /// Monotonic timer fired.
    pub const TIMER: u32 = 16;
}

/// Readiness query for one logical stream or listener handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollInterest {
    /// Logical handle (`StreamHandle.0` or `ListenerHandle.0`).
    pub handle: HandleId,
    /// Requested [`ready`] bitmask.
    pub interest: u32,
}

/// Readiness result returned by [`NetHandleCap::poll_ready`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollEvent {
    /// Logical handle (`StreamHandle.0` or `ListenerHandle.0`).
    pub handle: HandleId,
    /// Observed [`ready`] bitmask.
    pub events: u32,
}

/// Absolute monotonic deadline (`monotonic_abs_ns`), distinct from wall-clock `unix_ms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Deadline {
    /// Absolute monotonic nanoseconds timestamp. `u64::MAX` means unbounded.
    pub at_ns: u64,
}

impl Deadline {
    /// Sentinel unbounded deadline.
    pub const NONE: Self = Self { at_ns: u64::MAX };

    /// Creates an absolute monotonic deadline.
    pub const fn at_ns(at_ns: u64) -> Self {
        Self { at_ns }
    }

    /// Creates a deadline `duration_ns` in the future from `clock`.
    pub fn after(clock: &mut impl ClockCap, duration_ns: u64) -> Self {
        Self {
            at_ns: clock.now_ns().saturating_add(duration_ns),
        }
    }

    /// Returns `true` when `clock.now_ns() >= self.at_ns`.
    pub fn is_expired(self, clock: &mut impl ClockCap) -> bool {
        self.at_ns != u64::MAX && clock.now_ns() >= self.at_ns
    }

    /// Remaining monotonic nanoseconds before expiry (`0` if expired).
    pub fn remaining_ns(self, clock: &mut impl ClockCap) -> u64 {
        if self.at_ns == u64::MAX {
            u64::MAX
        } else {
            self.at_ns.saturating_sub(clock.now_ns())
        }
    }

    /// Returns [`IoErrorKind::TimedOut`] if expired.
    pub fn check(self, clock: &mut impl ClockCap) -> IoResult<()> {
        if self.is_expired(clock) {
            Err(IoError::new(
                IoErrorKind::TimedOut,
                "monotonic deadline expired",
            ))
        } else {
            Ok(())
        }
    }
}

/// Cooperative cancellation token shared across I/O waits.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    /// Creates an uncancelled token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Signals cancellation to all holders of this token.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// Returns `true` if [`Self::cancel`] has been called.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Returns [`IoErrorKind::Cancelled`] if cancelled.
    pub fn check(&self) -> IoResult<()> {
        if self.is_cancelled() {
            Err(IoError::new(IoErrorKind::Cancelled, "operation cancelled"))
        } else {
            Ok(())
        }
    }
}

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

/// Capability category tag matching `contracts/v007_ops.toml` (`cap_kinds`).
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
    /// `Db` capability.
    Db = 9,
    /// `Chan` capability.
    Chan = 10,
    /// `Task` capability.
    Task = 11,
    /// `Http` capability.
    Http = 12,
    /// `Tls` capability.
    Tls = 13,
    /// Binary standard streams.
    Stdio = 14,
    /// Native desktop windows, input, drawing, clipboard, and scoped file picker.
    Desktop = 15,
}

/// Recording event kind tags matching `contracts/v007_ops.toml` (`run_event_kinds`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum RunEventKind {
    /// Generic capability call.
    CapCall = 1,
    /// Filesystem metadata reference token.
    FsMetaRef = 2,
    /// Cancellation event.
    Cancel = 3,
    /// Request boundary start.
    RequestStart = 4,
    /// Transaction starting row prestate.
    TxPrestate = 5,
    /// Transaction commit intent.
    TxCommitIntent = 6,
    /// Definitive transaction outcome.
    TxOutcome = 7,
    /// Response bytes written.
    ResponseSent = 8,
    /// Observed client disconnect.
    ClientDisconnect = 9,
    /// Recording loss / redaction gap.
    RecordGap = 10,
    /// Logical handle opened.
    HandleOpen = 11,
    /// Logical handle closed.
    HandleClose = 12,
}

/// Stable numeric trace operation IDs matching `contracts/v007_ops.toml`.
pub mod trace_op {
    /// `Clock.delta_secs`.
    pub const CLOCK_DELTA_SECS: u16 = 1;
    /// `Clock.now_ns`.
    pub const CLOCK_NOW_NS: u16 = 2;
    /// `Clock.unix_ms`.
    pub const CLOCK_UNIX_MS: u16 = 3;
    /// `Clock.sleep_until_ns`.
    pub const CLOCK_SLEEP_UNTIL_NS: u16 = 4;
    /// `Clock.poll_ready_timers`.
    pub const CLOCK_POLL_READY_TIMERS: u16 = 5;
    /// `Clock.deadline_after_ns`.
    pub const CLOCK_DEADLINE_AFTER_NS: u16 = 6;
    /// `Clock.is_expired`.
    pub const CLOCK_IS_EXPIRED: u16 = 7;

    /// `Stdio.read_bytes`.
    pub const STDIO_READ_BYTES: u16 = 601;
    /// `Stdio.write_bytes`.
    pub const STDIO_WRITE_BYTES: u16 = 602;
    /// `Stdio.flush`.
    pub const STDIO_FLUSH: u16 = 603;

    /// `Desktop.open`.
    pub const DESKTOP_OPEN: u16 = 701;
    /// `Desktop.close`.
    pub const DESKTOP_CLOSE: u16 = 702;
    /// `Desktop.next_event`.
    pub const DESKTOP_NEXT_EVENT: u16 = 703;
    /// `Desktop.begin_frame`.
    pub const DESKTOP_BEGIN_FRAME: u16 = 704;
    /// `Desktop.end_frame`.
    pub const DESKTOP_END_FRAME: u16 = 705;
    /// `Desktop.clipboard_get`.
    pub const DESKTOP_CLIPBOARD_GET: u16 = 706;
    /// `Desktop.clipboard_set`.
    pub const DESKTOP_CLIPBOARD_SET: u16 = 707;
    /// `Desktop.open_file_dialog`.
    pub const DESKTOP_OPEN_FILE_DIALOG: u16 = 708;
    /// `Desktop.save_file_dialog`.
    pub const DESKTOP_SAVE_FILE_DIALOG: u16 = 709;
    /// `Desktop.file_read`.
    pub const DESKTOP_FILE_READ: u16 = 710;
    /// `Desktop.file_write`.
    pub const DESKTOP_FILE_WRITE: u16 = 711;
    /// `Desktop.file_close`.
    pub const DESKTOP_FILE_CLOSE: u16 = 712;
    /// `Desktop.clear`.
    pub const DESKTOP_CLEAR: u16 = 713;
    /// `Desktop.fill_rect`.
    pub const DESKTOP_FILL_RECT: u16 = 714;
    /// `Desktop.stroke_rect`.
    pub const DESKTOP_STROKE_RECT: u16 = 715;
    /// `Desktop.draw_line`.
    pub const DESKTOP_DRAW_LINE: u16 = 716;
    /// `Desktop.draw_image`.
    pub const DESKTOP_DRAW_IMAGE: u16 = 717;
    /// `Desktop.push_clip`.
    pub const DESKTOP_PUSH_CLIP: u16 = 718;
    /// `Desktop.pop_clip`.
    pub const DESKTOP_POP_CLIP: u16 = 719;
    /// `Desktop.draw_text`.
    pub const DESKTOP_DRAW_TEXT: u16 = 720;
    /// `Desktop.measure_text`.
    pub const DESKTOP_MEASURE_TEXT: u16 = 721;
    /// `Desktop.a11y_commit`.
    pub const DESKTOP_A11Y_COMMIT: u16 = 722;
    /// `Desktop.menu_set`.
    pub const DESKTOP_MENU_SET: u16 = 723;
    /// `Desktop.text_input_start`.
    pub const DESKTOP_TEXT_INPUT_START: u16 = 724;
    /// `Desktop.text_input_stop`.
    pub const DESKTOP_TEXT_INPUT_STOP: u16 = 725;

    /// `Fs.open`.
    pub const FS_OPEN: u16 = 101;
    /// `File.read`.
    pub const FS_READ: u16 = 102;
    /// `File.write`.
    pub const FS_WRITE: u16 = 103;
    /// `Fs.stat`.
    pub const FS_STAT: u16 = 104;
    /// `File.sync`.
    pub const FS_SYNC: u16 = 105;
    /// `Fs.rename`.
    pub const FS_RENAME: u16 = 106;
    /// `File.close`.
    pub const FS_CLOSE: u16 = 107;
    /// `Fs.sync_dir`.
    pub const FS_SYNC_DIR: u16 = 108;
    /// `Fs.remove`.
    pub const FS_REMOVE: u16 = 109;
    /// `Fs.mkdir_all`.
    pub const FS_MKDIR_ALL: u16 = 110;
    /// `Fs.read_dir`.
    pub const FS_READ_DIR: u16 = 111;
    /// `Fs.read_bytes`.
    pub const FS_READ_BYTES: u16 = 112;
    /// `Fs.write_atomic`.
    pub const FS_WRITE_ATOMIC: u16 = 113;
    /// `Fs.exists`.
    pub const FS_EXISTS: u16 = 114;
    /// `Fs.mkdir_p`.
    pub const FS_MKDIR_P: u16 = 115;

    /// `Net.tcp_listen`.
    pub const NET_TCP_LISTEN: u16 = 201;
    /// `TcpListener.local_addr`.
    pub const NET_LOCAL_ADDR: u16 = 202;
    /// `TcpListener.accept`.
    pub const NET_ACCEPT: u16 = 203;
    /// `Net.tcp_connect`.
    pub const NET_TCP_CONNECT: u16 = 204;
    /// `TcpStream.read`.
    pub const NET_READ: u16 = 205;
    /// `TcpStream.write`.
    pub const NET_WRITE: u16 = 206;
    /// `TcpStream.poll_ready`.
    pub const NET_POLL_READY: u16 = 207;
    /// `TcpStream.shutdown_write`.
    pub const NET_SHUTDOWN_WRITE: u16 = 208;
    /// `TcpStream.close`.
    pub const NET_TCP_CLOSE: u16 = 209;
    /// `TcpListener.close`.
    pub const NET_LISTENER_CLOSE: u16 = 210;
}

/// Boundary event passed to [`CapRecordSink`] without allocating on the hot path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordEvent {
    /// Capability category.
    pub cap: CapKind,
    /// Capability-specific operation code from [`trace_op`].
    pub op: u16,
    /// Canonical argument hash.
    pub arg_hash: u64,
    /// Outcome code (`0` = ok, nonzero = `IoErrorKind` discriminant).
    pub status: u16,
    /// Optional metadata token for `Fs` operations.
    pub meta: Option<FsMetaToken>,
    /// Optional scalar return summary (bytes transferred, handle id, timer id, random word, etc.).
    pub value: u64,
}

/// Zero-allocation flight-recorder sink for T14 `.slimerun` integration.
pub trait CapRecordSink {
    /// Records one completed capability boundary call.
    fn record(&mut self, event: RecordEvent);
}

/// Zero-overhead disabled recording sink (compiles to a no-op with zero events).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopSink;

impl CapRecordSink for NoopSink {
    #[inline(always)]
    fn record(&mut self, _event: RecordEvent) {}
}

/// Standard output/error capability.
pub trait ConsoleCap {
    /// Writes bytes to stdout.
    fn write_stdout(&mut self, data: &[u8]) -> IoResult<()>;
    /// Writes bytes to stderr.
    fn write_stderr(&mut self, data: &[u8]) -> IoResult<()>;
}

/// Legacy path-based filesystem capability (retained for v0.0.6 callers).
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

/// v0.0.7 rooted handle-based filesystem capability using generation-counted [`FileHandle`]s.
pub trait FsHandleCap {
    /// Opens a file strictly inside the configured root grant.
    fn open_file(&mut self, path: &str, mode: OpenMode) -> IoResult<FileHandle>;
    /// Reads up to `buf.len()` bytes starting at the handle cursor; `Ok(0)` indicates EOF.
    fn read_file(&mut self, handle: FileHandle, buf: &mut [u8]) -> IoResult<usize>;
    /// Writes up to `data.len()` bytes starting at the handle cursor (may be short).
    fn write_file(&mut self, handle: FileHandle, data: &[u8]) -> IoResult<usize>;
    /// Returns metadata for an open file handle.
    fn file_meta(&mut self, handle: FileHandle) -> IoResult<FileMeta>;
    /// Flushes durable data/metadata for an open file handle.
    fn sync_file(&mut self, handle: FileHandle) -> IoResult<()>;
    /// Closes an open file handle, surfacing durability/close errors and retiring its generation.
    fn close_file(&mut self, handle: FileHandle) -> IoResult<()>;
    /// Returns metadata for `path` strictly inside the configured root.
    fn stat_path(&mut self, path: &str) -> IoResult<FileMeta>;
    /// Return false only for a missing entry. Preserve denial and I/O errors.
    fn exists_rooted(&mut self, path: &str) -> IoResult<bool> {
        match self.stat_path(path) {
            Ok(_) => Ok(true),
            Err(e) if e.kind == IoErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }
    /// Create all missing parent directories.
    fn mkdir_p_rooted(&mut self, path: &str) -> IoResult<()> {
        self.mkdir_all_rooted(path)
    }
    /// Read a complete binary file. Stream larger files via `Fs.open`.
    fn read_bytes_rooted(&mut self, path: &str) -> IoResult<Vec<u8>> {
        const LIMIT: usize = 16 * 1024 * 1024;
        let handle = self.open_file(path, OpenMode::read_only())?;
        let result = (|| {
            let mut data = Vec::new();
            let mut chunk = [0u8; 8192];
            loop {
                let n = self.read_file(handle, &mut chunk)?;
                if n == 0 { return Ok(data); }
                if data.len() + n > LIMIT {
                    return Err(IoError::new(IoErrorKind::LimitExceeded, "use Fs.open for large files"));
                }
                data.extend_from_slice(&chunk[..n]);
            }
        })();
        let close = self.close_file(handle);
        result.and_then(|data| close.map(|()| data))
    }
    /// Replace a file with a complete payload or leave the original in place
    /// on pre-commit failure. Providers must never emulate this by truncating.
    fn write_atomic_rooted(&mut self, _path: &str, _data: &[u8]) -> IoResult<()> {
        Err(IoError::new(IoErrorKind::NotSupported, "atomic replacement unavailable"))
    }
    /// Atomically renames `from` to `to` strictly inside the configured root.
    fn rename_rooted(&mut self, from: &str, to: &str) -> IoResult<()>;
    /// Explicitly fsyncs a directory inside the configured root where supported.
    fn sync_dir(&mut self, path: &str) -> IoResult<()>;
    /// Removes a file or empty directory strictly inside the configured root.
    fn remove_rooted(&mut self, path: &str) -> IoResult<()>;
    /// Creates directory and missing parents strictly inside the configured root.
    fn mkdir_all_rooted(&mut self, path: &str) -> IoResult<()>;
    /// Returns sorted direct child entry names inside the configured root.
    fn read_dir_rooted(&mut self, path: &str) -> IoResult<Vec<String>>;
    /// Returns the number of currently live open file handles.
    fn live_file_handles(&self) -> usize;
}

/// Legacy non-blocking TCP, UDP, and DNS capability (retained for v0.0.6 callers).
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

/// v0.0.7 grant-enforced, generation-counted TCP transport capability.
pub trait NetHandleCap {
    /// Binds a non-blocking TCP listener at `addr` (port `0` picks an ephemeral port).
    fn bind_tcp(&mut self, addr: SocketAddr) -> IoResult<ListenerHandle>;
    /// Binds a non-blocking IPv4 or IPv6 listener parsed from `"ip:port"` or `"[ipv6]:port"`.
    fn bind_tcp_addr(&mut self, _addr: &str) -> IoResult<ListenerHandle> {
        Err(IoError::new(
            IoErrorKind::NotSupported,
            "bind_tcp_addr unsupported by provider",
        ))
    }
    /// Queries the bound local address of `listener`.
    fn listener_local_addr(&self, listener: ListenerHandle) -> IoResult<SocketAddr>;
    /// Queries the remote peer address of `stream`.
    fn stream_peer_addr(&self, _stream: StreamHandle) -> IoResult<SocketAddr> {
        Err(IoError::new(
            IoErrorKind::NotSupported,
            "stream_peer_addr unsupported by provider",
        ))
    }
    /// Accepts a pending connection, enforcing connection limits (`WouldBlock` if none).
    fn accept_tcp(&mut self, listener: ListenerHandle) -> IoResult<(StreamHandle, SocketAddr)>;
    /// Connects to `addr`, enforcing [`NetGrant`] and connection limits.
    fn connect_tcp(&mut self, addr: SocketAddr) -> IoResult<StreamHandle>;
    /// Connects to an IPv4/IPv6 literal or granted hostname (single DNS lookup, anti-SSRF).
    fn connect_tcp_host(
        &mut self,
        _host: &str,
        _port: u16,
        _deadline: Deadline,
        _clock: &mut impl ClockCap,
    ) -> IoResult<StreamHandle> {
        Err(IoError::new(
            IoErrorKind::NotSupported,
            "connect_tcp_host unsupported by provider",
        ))
    }
    /// Non-blocking read into caller-owned `buf` (`Ok(0)` = EOF, `WouldBlock` = retry).
    fn read_stream(&mut self, stream: StreamHandle, buf: &mut [u8]) -> IoResult<usize>;
    /// Non-blocking write from caller-owned `buf` (may be short; `WouldBlock` on backpressure).
    fn write_stream(&mut self, stream: StreamHandle, buf: &[u8]) -> IoResult<usize>;
    /// Queries readiness for `interest` without busy-spinning past `deadline`.
    fn poll_ready(
        &mut self,
        stream: StreamHandle,
        interest: u32,
        deadline: Deadline,
        clock: &mut impl ClockCap,
        cancel: &CancelToken,
    ) -> IoResult<u32>;
    /// Half-closes the write side (`FIN`) while preserving reads from the peer.
    fn shutdown_write(&mut self, stream: StreamHandle) -> IoResult<()>;
    /// Closes a stream handle and releases its connection slot.
    fn close_stream(&mut self, stream: StreamHandle) -> IoResult<()>;
    /// Closes a listener handle and releases its slot.
    fn close_listener(&mut self, listener: ListenerHandle) -> IoResult<()>;
    /// Returns `(live_listeners, live_streams)` for leak accounting.
    fn live_net_handles(&self) -> (usize, usize);
    /// Optional host poll descriptor for a live listener (`None` for opaque/memory providers).
    fn poll_fd_listener(&self, _listener: ListenerHandle) -> Option<i32> {
        None
    }
    /// Optional host poll descriptor for a live stream (`write` selects write readiness).
    fn poll_fd_stream(&self, _stream: StreamHandle, _write: bool) -> Option<i32> {
        None
    }
}

/// Monotonic & wall-clock timer capability.
pub trait ClockCap {
    /// Monotonic nanoseconds since clock epoch (never affected by wall-clock jumps).
    fn now_ns(&mut self) -> u64;
    /// Unix timestamp in milliseconds (wall clock domain).
    fn unix_ms(&mut self) -> u64;
    /// Seconds elapsed since previous `delta_secs` call.
    fn delta_secs(&mut self) -> f64;
    /// Registers a timer firing at or after `deadline_ns`.
    fn sleep_until_ns(&mut self, deadline_ns: u64) -> TimerId;
    /// Returns IDs of all timers whose deadlines have passed in deadline order.
    fn poll_ready_timers(&mut self) -> Vec<TimerId>;
    /// Computes an absolute monotonic deadline `duration_ns` from `now_ns()`.
    fn deadline_after_ns(&mut self, duration_ns: u64) -> u64 {
        self.now_ns().saturating_add(duration_ns)
    }
    /// Returns `true` iff `now_ns() >= deadline_ns`.
    fn is_expired(&mut self, deadline_ns: u64) -> bool {
        deadline_ns != u64::MAX && self.now_ns() >= deadline_ns
    }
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
