//! Recording and fault-injection adapters forwarding capability calls to a
//! [`CapRecordSink`] using logical handle IDs (never raw FDs or pointers).
//!
//! When recording is disabled, compose with [`crate::NoopSink`], which compiles
//! down to zero events, zero branches, and zero allocations.

use crate::{
    fnv1a64, trace_op, CancelToken, CapKind, CapRecordSink, ClockCap, Deadline, FileHandle,
    FileMeta, FsCap, FsHandleCap, FsMetaToken, IoError, IoErrorKind, IoResult, ListenerHandle,
    NetHandleCap, OpenMode, RecordEvent, SocketAddr, StreamHandle, TimerId,
};

/// Detailed recorded entry captured by [`CaptureSink`] for offline replay and audit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedEntry {
    /// Compact hot-path event header.
    pub event: RecordEvent,
    /// Optional captured input/output bytes (only when explicitly enabled).
    pub payload: Option<Vec<u8>>,
}

/// Opt-in bounded in-memory [`CapRecordSink`] recording events for tests and replay.
#[derive(Clone, Debug)]
pub struct CaptureSink {
    events: Vec<RecordedEntry>,
    max_events: usize,
    dropped: usize,
}

impl Default for CaptureSink {
    fn default() -> Self {
        Self::new(4096)
    }
}

impl CaptureSink {
    /// Creates a bounded sink keeping at most `max_events` events.
    pub fn new(max_events: usize) -> Self {
        Self {
            events: Vec::new(),
            max_events,
            dropped: 0,
        }
    }

    /// Returns recorded entries.
    pub fn entries(&self) -> &[RecordedEntry] {
        &self.events
    }

    /// Returns the number of events dropped due to the configured bound.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Records an event with optional payload bytes.
    pub fn record_with_payload(&mut self, event: RecordEvent, payload: Option<Vec<u8>>) {
        if self.events.len() >= self.max_events {
            self.dropped += 1;
            return;
        }
        self.events.push(RecordedEntry { event, payload });
    }
}

impl CapRecordSink for CaptureSink {
    fn record(&mut self, event: RecordEvent) {
        self.record_with_payload(event, None);
    }
}

/// Wraps any [`FsCap`] or [`FsHandleCap`] implementation and emits trace events
/// aligned with `contracts/v007_ops.toml` (`Fs` op IDs `101..=115`).
pub struct RecordedFs<'a, F, S> {
    inner: &'a mut F,
    sink: &'a mut S,
}

impl<'a, F, S: CapRecordSink> RecordedFs<'a, F, S> {
    /// Attaches a flight-recorder sink around `inner`.
    pub fn new(inner: &'a mut F, sink: &'a mut S) -> Self {
        Self { inner, sink }
    }

    fn emit(&mut self, op: u16, arg_hash: u64, status: u16, meta: Option<FsMetaToken>, value: u64) {
        self.sink.record(RecordEvent {
            cap: CapKind::Fs,
            op,
            arg_hash,
            status,
            meta,
            value,
        });
    }
}

fn err_status(e: &IoErrorKind) -> u16 {
    *e as u16
}

impl<F: FsCap, S: CapRecordSink> FsCap for RecordedFs<'_, F, S> {
    fn read(&mut self, path: &str) -> IoResult<Vec<u8>> {
        let ph = fnv1a64(path.as_bytes());
        let meta = self.inner.stat(path).ok();
        match self.inner.read(path) {
            Ok(bytes) => {
                self.emit(trace_op::FS_READ, ph, 0, meta, bytes.len() as u64);
                Ok(bytes)
            }
            Err(e) => {
                self.emit(trace_op::FS_READ, ph, err_status(&e.kind), meta, 0);
                Err(e)
            }
        }
    }

    fn write(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.write(path, data) {
            Ok(()) => {
                let meta = self.inner.stat(path).ok();
                self.emit(trace_op::FS_WRITE, ph, 0, meta, data.len() as u64);
                Ok(())
            }
            Err(e) => {
                self.emit(trace_op::FS_WRITE, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn append(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.append(path, data) {
            Ok(()) => {
                let meta = self.inner.stat(path).ok();
                self.emit(trace_op::FS_WRITE, ph, 0, meta, data.len() as u64);
                Ok(())
            }
            Err(e) => {
                self.emit(trace_op::FS_WRITE, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn rename(&mut self, from: &str, to: &str) -> IoResult<()> {
        let ph = fnv1a64(from.as_bytes()) ^ fnv1a64(to.as_bytes()).rotate_left(17);
        match self.inner.rename(from, to) {
            Ok(()) => {
                let meta = self.inner.stat(to).ok();
                self.emit(trace_op::FS_RENAME, ph, 0, meta, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(trace_op::FS_RENAME, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn sync(&mut self, path: &str) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.sync(path) {
            Ok(()) => {
                let meta = self.inner.stat(path).ok();
                self.emit(trace_op::FS_SYNC, ph, 0, meta, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(trace_op::FS_SYNC, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn remove(&mut self, path: &str) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.remove(path) {
            Ok(()) => {
                self.emit(trace_op::FS_REMOVE, ph, 0, None, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(trace_op::FS_REMOVE, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn mkdir_all(&mut self, path: &str) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.mkdir_all(path) {
            Ok(()) => {
                self.emit(trace_op::FS_MKDIR_ALL, ph, 0, None, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(trace_op::FS_MKDIR_ALL, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn read_dir(&mut self, path: &str) -> IoResult<Vec<String>> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.read_dir(path) {
            Ok(entries) => {
                self.emit(trace_op::FS_READ_DIR, ph, 0, None, entries.len() as u64);
                Ok(entries)
            }
            Err(e) => {
                self.emit(trace_op::FS_READ_DIR, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn stat(&mut self, path: &str) -> IoResult<FsMetaToken> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.stat(path) {
            Ok(meta) => {
                self.emit(trace_op::FS_STAT, ph, 0, Some(meta), meta.size);
                Ok(meta)
            }
            Err(e) => {
                self.emit(trace_op::FS_STAT, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }
}

impl<F: FsHandleCap, S: CapRecordSink> FsHandleCap for RecordedFs<'_, F, S> {
    fn open_file(&mut self, path: &str, mode: OpenMode) -> IoResult<FileHandle> {
        let ph = fnv1a64(path.as_bytes()) ^ u64::from(mode.to_bits());
        match self.inner.open_file(path, mode) {
            Ok(h) => {
                self.emit(trace_op::FS_OPEN, ph, 0, None, h.0.raw());
                Ok(h)
            }
            Err(e) => {
                self.emit(trace_op::FS_OPEN, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn read_file(&mut self, handle: FileHandle, buf: &mut [u8]) -> IoResult<usize> {
        match self.inner.read_file(handle, buf) {
            Ok(n) => {
                self.emit(trace_op::FS_READ, handle.0.raw(), 0, None, n as u64);
                Ok(n)
            }
            Err(e) => {
                self.emit(
                    trace_op::FS_READ,
                    handle.0.raw(),
                    err_status(&e.kind),
                    None,
                    0,
                );
                Err(e)
            }
        }
    }

    fn write_file(&mut self, handle: FileHandle, data: &[u8]) -> IoResult<usize> {
        match self.inner.write_file(handle, data) {
            Ok(n) => {
                self.emit(trace_op::FS_WRITE, handle.0.raw(), 0, None, n as u64);
                Ok(n)
            }
            Err(e) => {
                self.emit(
                    trace_op::FS_WRITE,
                    handle.0.raw(),
                    err_status(&e.kind),
                    None,
                    0,
                );
                Err(e)
            }
        }
    }

    fn file_meta(&mut self, handle: FileHandle) -> IoResult<FileMeta> {
        match self.inner.file_meta(handle) {
            Ok(m) => {
                self.emit(
                    trace_op::FS_STAT,
                    handle.0.raw(),
                    0,
                    Some(m.token),
                    m.token.size,
                );
                Ok(m)
            }
            Err(e) => {
                self.emit(
                    trace_op::FS_STAT,
                    handle.0.raw(),
                    err_status(&e.kind),
                    None,
                    0,
                );
                Err(e)
            }
        }
    }

    fn sync_file(&mut self, handle: FileHandle) -> IoResult<()> {
        match self.inner.sync_file(handle) {
            Ok(()) => {
                self.emit(trace_op::FS_SYNC, handle.0.raw(), 0, None, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(
                    trace_op::FS_SYNC,
                    handle.0.raw(),
                    err_status(&e.kind),
                    None,
                    0,
                );
                Err(e)
            }
        }
    }

    fn close_file(&mut self, handle: FileHandle) -> IoResult<()> {
        match self.inner.close_file(handle) {
            Ok(()) => {
                self.emit(trace_op::FS_CLOSE, handle.0.raw(), 0, None, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(
                    trace_op::FS_CLOSE,
                    handle.0.raw(),
                    err_status(&e.kind),
                    None,
                    0,
                );
                Err(e)
            }
        }
    }

    fn stat_path(&mut self, path: &str) -> IoResult<FileMeta> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.stat_path(path) {
            Ok(m) => {
                self.emit(trace_op::FS_STAT, ph, 0, Some(m.token), m.token.size);
                Ok(m)
            }
            Err(e) => {
                self.emit(trace_op::FS_STAT, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn read_bytes_rooted(&mut self, path: &str) -> IoResult<Vec<u8>> {
        let result = self.inner.read_bytes_rooted(path);
        let (status, size) = match &result {
            Ok(data) => (0, data.len() as u64),
            Err(e) => (err_status(&e.kind), 0),
        };
        self.emit(trace_op::FS_READ_BYTES, fnv1a64(path.as_bytes()), status, None, size);
        result
    }

    fn write_atomic_rooted(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        let result = self.inner.write_atomic_rooted(path, data);
        let status = result.as_ref().err().map_or(0, |e| err_status(&e.kind));
        self.emit(trace_op::FS_WRITE_ATOMIC, fnv1a64(path.as_bytes()), status, None, data.len() as u64);
        result
    }

    fn exists_rooted(&mut self, path: &str) -> IoResult<bool> {
        let result = self.inner.exists_rooted(path);
        let status = result.as_ref().err().map_or(0, |e| err_status(&e.kind));
        self.emit(trace_op::FS_EXISTS, fnv1a64(path.as_bytes()), status, None, u64::from(result == Ok(true)));
        result
    }

    fn mkdir_p_rooted(&mut self, path: &str) -> IoResult<()> {
        let result = self.inner.mkdir_p_rooted(path);
        let status = result.as_ref().err().map_or(0, |e| err_status(&e.kind));
        self.emit(trace_op::FS_MKDIR_P, fnv1a64(path.as_bytes()), status, None, 0);
        result
    }

    fn rename_rooted(&mut self, from: &str, to: &str) -> IoResult<()> {
        let ph = fnv1a64(from.as_bytes()) ^ fnv1a64(to.as_bytes()).rotate_left(17);
        match self.inner.rename_rooted(from, to) {
            Ok(()) => {
                self.emit(trace_op::FS_RENAME, ph, 0, None, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(trace_op::FS_RENAME, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn sync_dir(&mut self, path: &str) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.sync_dir(path) {
            Ok(()) => {
                self.emit(trace_op::FS_SYNC_DIR, ph, 0, None, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(trace_op::FS_SYNC_DIR, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn remove_rooted(&mut self, path: &str) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.remove_rooted(path) {
            Ok(()) => {
                self.emit(trace_op::FS_REMOVE, ph, 0, None, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(trace_op::FS_REMOVE, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn mkdir_all_rooted(&mut self, path: &str) -> IoResult<()> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.mkdir_all_rooted(path) {
            Ok(()) => {
                self.emit(trace_op::FS_MKDIR_ALL, ph, 0, None, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(trace_op::FS_MKDIR_ALL, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn read_dir_rooted(&mut self, path: &str) -> IoResult<Vec<String>> {
        let ph = fnv1a64(path.as_bytes());
        match self.inner.read_dir_rooted(path) {
            Ok(entries) => {
                self.emit(trace_op::FS_READ_DIR, ph, 0, None, entries.len() as u64);
                Ok(entries)
            }
            Err(e) => {
                self.emit(trace_op::FS_READ_DIR, ph, err_status(&e.kind), None, 0);
                Err(e)
            }
        }
    }

    fn live_file_handles(&self) -> usize {
        self.inner.live_file_handles()
    }
}

/// Wraps any [`NetHandleCap`] and emits trace events using logical handles (`201..=210`).
pub struct RecordedNet<'a, N, S> {
    inner: &'a mut N,
    sink: &'a mut S,
}

impl<'a, N: NetHandleCap, S: CapRecordSink> RecordedNet<'a, N, S> {
    /// Attaches a flight-recorder sink around `inner`.
    pub fn new(inner: &'a mut N, sink: &'a mut S) -> Self {
        Self { inner, sink }
    }

    fn emit(&mut self, op: u16, arg_hash: u64, status: u16, value: u64) {
        self.sink.record(RecordEvent {
            cap: CapKind::Net,
            op,
            arg_hash,
            status,
            meta: None,
            value,
        });
    }
}

fn addr_hash(addr: SocketAddr) -> u64 {
    let mut b = [0u8; 6];
    b[..4].copy_from_slice(&addr.ip);
    b[4..].copy_from_slice(&addr.port.to_be_bytes());
    fnv1a64(&b)
}

impl<N: NetHandleCap, S: CapRecordSink> NetHandleCap for RecordedNet<'_, N, S> {
    fn bind_tcp(&mut self, addr: SocketAddr) -> IoResult<ListenerHandle> {
        let h = addr_hash(addr);
        match self.inner.bind_tcp(addr) {
            Ok(id) => {
                self.emit(trace_op::NET_TCP_LISTEN, h, 0, id.0.raw());
                Ok(id)
            }
            Err(e) => {
                self.emit(trace_op::NET_TCP_LISTEN, h, err_status(&e.kind), 0);
                Err(e)
            }
        }
    }

    fn listener_local_addr(&self, listener: ListenerHandle) -> IoResult<SocketAddr> {
        self.inner.listener_local_addr(listener)
    }

    fn stream_peer_addr(&self, stream: StreamHandle) -> IoResult<SocketAddr> {
        self.inner.stream_peer_addr(stream)
    }

    fn accept_tcp(&mut self, listener: ListenerHandle) -> IoResult<(StreamHandle, SocketAddr)> {
        match self.inner.accept_tcp(listener) {
            Ok((sid, peer)) => {
                self.emit(trace_op::NET_ACCEPT, listener.0.raw(), 0, sid.0.raw());
                Ok((sid, peer))
            }
            Err(e) => {
                self.emit(
                    trace_op::NET_ACCEPT,
                    listener.0.raw(),
                    err_status(&e.kind),
                    0,
                );
                Err(e)
            }
        }
    }

    fn connect_tcp(&mut self, addr: SocketAddr) -> IoResult<StreamHandle> {
        let h = addr_hash(addr);
        match self.inner.connect_tcp(addr) {
            Ok(sid) => {
                self.emit(trace_op::NET_TCP_CONNECT, h, 0, sid.0.raw());
                Ok(sid)
            }
            Err(e) => {
                self.emit(trace_op::NET_TCP_CONNECT, h, err_status(&e.kind), 0);
                Err(e)
            }
        }
    }

    fn read_stream(&mut self, stream: StreamHandle, buf: &mut [u8]) -> IoResult<usize> {
        match self.inner.read_stream(stream, buf) {
            Ok(n) => {
                self.emit(trace_op::NET_READ, stream.0.raw(), 0, n as u64);
                Ok(n)
            }
            Err(e) => {
                self.emit(
                    trace_op::NET_READ,
                    stream.0.raw(),
                    err_status(&e.kind),
                    0,
                );
                Err(e)
            }
        }
    }

    fn write_stream(&mut self, stream: StreamHandle, buf: &[u8]) -> IoResult<usize> {
        match self.inner.write_stream(stream, buf) {
            Ok(n) => {
                self.emit(trace_op::NET_WRITE, stream.0.raw(), 0, n as u64);
                Ok(n)
            }
            Err(e) => {
                self.emit(
                    trace_op::NET_WRITE,
                    stream.0.raw(),
                    err_status(&e.kind),
                    0,
                );
                Err(e)
            }
        }
    }

    fn poll_ready(
        &mut self,
        stream: StreamHandle,
        interest: u32,
        deadline: Deadline,
        clock: &mut impl ClockCap,
        cancel: &CancelToken,
    ) -> IoResult<u32> {
        match self
            .inner
            .poll_ready(stream, interest, deadline, clock, cancel)
        {
            Ok(ev) => {
                self.emit(trace_op::NET_POLL_READY, stream.0.raw(), 0, u64::from(ev));
                Ok(ev)
            }
            Err(e) => {
                self.emit(
                    trace_op::NET_POLL_READY,
                    stream.0.raw(),
                    err_status(&e.kind),
                    0,
                );
                Err(e)
            }
        }
    }

    fn shutdown_write(&mut self, stream: StreamHandle) -> IoResult<()> {
        match self.inner.shutdown_write(stream) {
            Ok(()) => {
                self.emit(trace_op::NET_SHUTDOWN_WRITE, stream.0.raw(), 0, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(
                    trace_op::NET_SHUTDOWN_WRITE,
                    stream.0.raw(),
                    err_status(&e.kind),
                    0,
                );
                Err(e)
            }
        }
    }

    fn close_stream(&mut self, stream: StreamHandle) -> IoResult<()> {
        match self.inner.close_stream(stream) {
            Ok(()) => {
                self.emit(trace_op::NET_TCP_CLOSE, stream.0.raw(), 0, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(
                    trace_op::NET_TCP_CLOSE,
                    stream.0.raw(),
                    err_status(&e.kind),
                    0,
                );
                Err(e)
            }
        }
    }

    fn close_listener(&mut self, listener: ListenerHandle) -> IoResult<()> {
        match self.inner.close_listener(listener) {
            Ok(()) => {
                self.emit(trace_op::NET_LISTENER_CLOSE, listener.0.raw(), 0, 0);
                Ok(())
            }
            Err(e) => {
                self.emit(
                    trace_op::NET_LISTENER_CLOSE,
                    listener.0.raw(),
                    err_status(&e.kind),
                    0,
                );
                Err(e)
            }
        }
    }

    fn live_net_handles(&self) -> (usize, usize) {
        self.inner.live_net_handles()
    }
}

/// Wraps any [`ClockCap`] and emits trace events (`1..=7`).
pub struct RecordedClock<'a, C, S> {
    inner: &'a mut C,
    sink: &'a mut S,
}

impl<'a, C: ClockCap, S: CapRecordSink> RecordedClock<'a, C, S> {
    /// Attaches a flight-recorder sink around `inner`.
    pub fn new(inner: &'a mut C, sink: &'a mut S) -> Self {
        Self { inner, sink }
    }

    fn emit(&mut self, op: u16, arg_hash: u64, value: u64) {
        self.sink.record(RecordEvent {
            cap: CapKind::Clock,
            op,
            arg_hash,
            status: 0,
            meta: None,
            value,
        });
    }
}

impl<C: ClockCap, S: CapRecordSink> ClockCap for RecordedClock<'_, C, S> {
    fn now_ns(&mut self) -> u64 {
        let v = self.inner.now_ns();
        self.emit(trace_op::CLOCK_NOW_NS, 0, v);
        v
    }

    fn unix_ms(&mut self) -> u64 {
        let v = self.inner.unix_ms();
        self.emit(trace_op::CLOCK_UNIX_MS, 0, v);
        v
    }

    fn delta_secs(&mut self) -> f64 {
        let v = self.inner.delta_secs();
        self.emit(trace_op::CLOCK_DELTA_SECS, 0, v.to_bits());
        v
    }

    fn sleep_until_ns(&mut self, deadline_ns: u64) -> TimerId {
        let id = self.inner.sleep_until_ns(deadline_ns);
        self.emit(trace_op::CLOCK_SLEEP_UNTIL_NS, deadline_ns, id.0);
        id
    }

    fn poll_ready_timers(&mut self) -> Vec<TimerId> {
        let ids = self.inner.poll_ready_timers();
        self.emit(trace_op::CLOCK_POLL_READY_TIMERS, 0, ids.len() as u64);
        ids
    }

    fn deadline_after_ns(&mut self, duration_ns: u64) -> u64 {
        let d = self.inner.deadline_after_ns(duration_ns);
        self.emit(trace_op::CLOCK_DEADLINE_AFTER_NS, duration_ns, d);
        d
    }

    fn is_expired(&mut self, deadline_ns: u64) -> bool {
        let ex = self.inner.is_expired(deadline_ns);
        self.emit(trace_op::CLOCK_IS_EXPIRED, deadline_ns, u64::from(ex));
        ex
    }
}

/// Fault-injection wrapper over any [`FsHandleCap`] so identical partial-I/O,
/// interrupted-write, ENOSPC, failed-sync, and denied-access tests execute across
/// Memory, OS, and Recorded providers.
pub struct FaultInjectFs<'a, F> {
    inner: &'a mut F,
    /// Optional byte cap per `read_file` call (simulates short reads).
    pub max_read_chunk: Option<usize>,
    /// Optional byte cap per `write_file` call (simulates short writes).
    pub max_write_chunk: Option<usize>,
    /// One-shot error injected on next `write_file`.
    pub next_write_err: Option<IoErrorKind>,
    /// One-shot error injected on next `sync_file` or `sync_dir`.
    pub next_sync_err: Option<IoErrorKind>,
    /// One-shot error injected on next `open_file`.
    pub next_open_err: Option<IoErrorKind>,
    /// One-shot error injected on next `close_file`.
    pub next_close_err: Option<IoErrorKind>,
}

impl<'a, F: FsHandleCap> FaultInjectFs<'a, F> {
    /// Wraps `inner` with no faults active.
    pub fn new(inner: &'a mut F) -> Self {
        Self {
            inner,
            max_read_chunk: None,
            max_write_chunk: None,
            next_write_err: None,
            next_sync_err: None,
            next_open_err: None,
            next_close_err: None,
        }
    }
}

impl<F: FsHandleCap> FsHandleCap for FaultInjectFs<'_, F> {
    fn open_file(&mut self, path: &str, mode: OpenMode) -> IoResult<FileHandle> {
        if let Some(kind) = self.next_open_err.take() {
            return Err(IoError::new(kind, "injected open fault"));
        }
        self.inner.open_file(path, mode)
    }

    fn read_file(&mut self, handle: FileHandle, buf: &mut [u8]) -> IoResult<usize> {
        let cap = self
            .max_read_chunk
            .map_or(buf.len(), |c| buf.len().min(c.max(1)));
        self.inner.read_file(handle, &mut buf[..cap])
    }

    fn write_file(&mut self, handle: FileHandle, data: &[u8]) -> IoResult<usize> {
        if let Some(kind) = self.next_write_err.take() {
            return Err(IoError::new(kind, "injected write fault"));
        }
        let cap = self
            .max_write_chunk
            .map_or(data.len(), |c| data.len().min(c.max(1)));
        self.inner.write_file(handle, &data[..cap])
    }

    fn file_meta(&mut self, handle: FileHandle) -> IoResult<FileMeta> {
        self.inner.file_meta(handle)
    }

    fn sync_file(&mut self, handle: FileHandle) -> IoResult<()> {
        if let Some(kind) = self.next_sync_err.take() {
            return Err(IoError::new(kind, "injected sync fault"));
        }
        self.inner.sync_file(handle)
    }

    fn close_file(&mut self, handle: FileHandle) -> IoResult<()> {
        let close_res = self.inner.close_file(handle);
        if let Some(kind) = self.next_close_err.take() {
            return Err(IoError::new(kind, "injected close fault"));
        }
        close_res
    }

    fn stat_path(&mut self, path: &str) -> IoResult<FileMeta> {
        self.inner.stat_path(path)
    }

    fn write_atomic_rooted(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        if let Some(kind) = self.next_open_err.take()
            .or_else(|| self.next_write_err.take())
            .or_else(|| self.next_sync_err.take())
            .or_else(|| self.next_close_err.take())
        {
            return Err(IoError::new(kind, "injected atomic replacement fault"));
        }
        self.inner.write_atomic_rooted(path, data)
    }

    fn rename_rooted(&mut self, from: &str, to: &str) -> IoResult<()> {
        self.inner.rename_rooted(from, to)
    }

    fn sync_dir(&mut self, path: &str) -> IoResult<()> {
        if let Some(kind) = self.next_sync_err.take() {
            return Err(IoError::new(kind, "injected sync_dir fault"));
        }
        self.inner.sync_dir(path)
    }

    fn remove_rooted(&mut self, path: &str) -> IoResult<()> {
        self.inner.remove_rooted(path)
    }

    fn mkdir_all_rooted(&mut self, path: &str) -> IoResult<()> {
        self.inner.mkdir_all_rooted(path)
    }

    fn read_dir_rooted(&mut self, path: &str) -> IoResult<Vec<String>> {
        self.inner.read_dir_rooted(path)
    }

    fn live_file_handles(&self) -> usize {
        self.inner.live_file_handles()
    }
}

/// Fault-injection wrapper over any [`NetHandleCap`] for fragmentation, short writes,
/// backpressure, RST, and disconnect testing across Memory, OS, and Recorded providers.
pub struct FaultInjectNet<'a, N> {
    inner: &'a mut N,
    /// Optional byte cap per `read_stream` call.
    pub max_read_chunk: Option<usize>,
    /// Optional byte cap per `write_stream` call.
    pub max_write_chunk: Option<usize>,
    /// One-shot error injected on next `read_stream`.
    pub next_read_err: Option<IoErrorKind>,
    /// One-shot error injected on next `write_stream`.
    pub next_write_err: Option<IoErrorKind>,
}

impl<'a, N: NetHandleCap> FaultInjectNet<'a, N> {
    /// Wraps `inner` with no faults active.
    pub fn new(inner: &'a mut N) -> Self {
        Self {
            inner,
            max_read_chunk: None,
            max_write_chunk: None,
            next_read_err: None,
            next_write_err: None,
        }
    }
}

impl<N: NetHandleCap> NetHandleCap for FaultInjectNet<'_, N> {
    fn bind_tcp(&mut self, addr: SocketAddr) -> IoResult<ListenerHandle> {
        self.inner.bind_tcp(addr)
    }

    fn listener_local_addr(&self, listener: ListenerHandle) -> IoResult<SocketAddr> {
        self.inner.listener_local_addr(listener)
    }

    fn stream_peer_addr(&self, stream: StreamHandle) -> IoResult<SocketAddr> {
        self.inner.stream_peer_addr(stream)
    }

    fn accept_tcp(&mut self, listener: ListenerHandle) -> IoResult<(StreamHandle, SocketAddr)> {
        self.inner.accept_tcp(listener)
    }

    fn connect_tcp(&mut self, addr: SocketAddr) -> IoResult<StreamHandle> {
        self.inner.connect_tcp(addr)
    }

    fn read_stream(&mut self, stream: StreamHandle, buf: &mut [u8]) -> IoResult<usize> {
        if let Some(kind) = self.next_read_err.take() {
            return Err(IoError::new(kind, "injected read fault"));
        }
        let cap = self
            .max_read_chunk
            .map_or(buf.len(), |c| buf.len().min(c.max(1)));
        self.inner.read_stream(stream, &mut buf[..cap])
    }

    fn write_stream(&mut self, stream: StreamHandle, buf: &[u8]) -> IoResult<usize> {
        if let Some(kind) = self.next_write_err.take() {
            return Err(IoError::new(kind, "injected write fault"));
        }
        let cap = self
            .max_write_chunk
            .map_or(buf.len(), |c| buf.len().min(c.max(1)));
        self.inner.write_stream(stream, &buf[..cap])
    }

    fn poll_ready(
        &mut self,
        stream: StreamHandle,
        interest: u32,
        deadline: Deadline,
        clock: &mut impl ClockCap,
        cancel: &CancelToken,
    ) -> IoResult<u32> {
        self.inner
            .poll_ready(stream, interest, deadline, clock, cancel)
    }

    fn shutdown_write(&mut self, stream: StreamHandle) -> IoResult<()> {
        self.inner.shutdown_write(stream)
    }

    fn close_stream(&mut self, stream: StreamHandle) -> IoResult<()> {
        self.inner.close_stream(stream)
    }

    fn close_listener(&mut self, listener: ListenerHandle) -> IoResult<()> {
        self.inner.close_listener(listener)
    }

    fn live_net_handles(&self) -> (usize, usize) {
        self.inner.live_net_handles()
    }
}
