//! CRC32C-framed write-ahead log (WAL) codec and abstract `StoreFs` (OS + crash-injecting memory).

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
#[cfg(not(unix))]
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::crc::crc32c;

/// 4-byte magic prefix marking each WAL commit frame.
pub const WAL_FRAME_MAGIC: [u8; 4] = *b"SLMF";

/// Header size preceding WAL payload: `magic(4) + seq(8) + op_count(4) + payload_len(4)`.
pub const WAL_HEADER_LEN: usize = 20;

/// Errors raised by storage I/O, corruption detection, or schema validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// Underlying filesystem I/O failure.
    Io(String),
    /// Simulated or real out-of-space failure (`ENOSPC`).
    NoSpace(String),
    /// Checksum mismatch, invalid magic, or malformed binary framing.
    Corrupt(String),
    /// Transaction conflict or invalid lifecycle operation.
    InvalidState(String),
    /// Attempted unique insert of a key that already exists.
    DuplicateKey(String),
    /// Durability of the commit is unknown after a failed sync/rollback; reopen and reconcile.
    CommitUncertain(String),
    /// Stored schema version did not match expected version.
    SchemaMismatch(String),
    /// Bounded pool/queue capacity saturated (load shedding / HTTP 429 equivalent).
    Overloaded(String),
    /// Bounded wait deadline expired before acquiring a pool lease (HTTP 504 equivalent).
    Timeout(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(m) => write!(f, "store I/O error: {m}"),
            Self::NoSpace(m) => write!(f, "store out of space (ENOSPC): {m}"),
            Self::Corrupt(m) => write!(f, "store corruption: {m}"),
            Self::InvalidState(m) => write!(f, "store invalid state: {m}"),
            Self::DuplicateKey(m) => write!(f, "store duplicate key: {m}"),
            Self::CommitUncertain(m) => write!(f, "store commit outcome uncertain: {m}"),
            Self::SchemaMismatch(m) => write!(f, "store schema mismatch: {m}"),
            Self::Overloaded(m) => write!(f, "store overloaded: {m}"),
            Self::Timeout(m) => write!(f, "store timeout: {m}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// Single logical mutation recorded inside a WAL commit frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalOp {
    /// Insert or overwrite `(table, key) -> value`.
    Put {
        /// Logical table or map name.
        table: String,
        /// Raw entry key bytes.
        key: Vec<u8>,
        /// Raw entry value bytes.
        value: Vec<u8>,
    },
    /// Remove `(table, key)` if present.
    Delete {
        /// Logical table or map name.
        table: String,
        /// Raw entry key bytes.
        key: Vec<u8>,
    },
}

/// Encodes a batch of operations into a single CRC32C-framed binary WAL commit record.
pub fn encode_wal_frame(seq: u64, ops: &[WalOp]) -> Result<Vec<u8>, StoreError> {
    let mut payload = Vec::new();
    for op in ops {
        match op {
            WalOp::Put { table, key, value } => {
                let tlen = u16::try_from(table.len())
                    .map_err(|_| StoreError::InvalidState("table name exceeds u16::MAX".into()))?;
                let klen = u32::try_from(key.len())
                    .map_err(|_| StoreError::InvalidState("key exceeds u32::MAX".into()))?;
                let vlen = u32::try_from(value.len())
                    .map_err(|_| StoreError::InvalidState("value exceeds u32::MAX".into()))?;
                payload.push(0x01);
                payload.extend_from_slice(&tlen.to_le_bytes());
                payload.extend_from_slice(table.as_bytes());
                payload.extend_from_slice(&klen.to_le_bytes());
                payload.extend_from_slice(key);
                payload.extend_from_slice(&vlen.to_le_bytes());
                payload.extend_from_slice(value);
            }
            WalOp::Delete { table, key } => {
                let tlen = u16::try_from(table.len())
                    .map_err(|_| StoreError::InvalidState("table name exceeds u16::MAX".into()))?;
                let klen = u32::try_from(key.len())
                    .map_err(|_| StoreError::InvalidState("key exceeds u32::MAX".into()))?;
                payload.push(0x02);
                payload.extend_from_slice(&tlen.to_le_bytes());
                payload.extend_from_slice(table.as_bytes());
                payload.extend_from_slice(&klen.to_le_bytes());
                payload.extend_from_slice(key);
            }
        }
    }
    let op_count = u32::try_from(ops.len())
        .map_err(|_| StoreError::InvalidState("op count exceeds u32::MAX".into()))?;
    let payload_len = u32::try_from(payload.len())
        .map_err(|_| StoreError::InvalidState("WAL payload exceeds u32::MAX".into()))?;

    let mut frame = Vec::with_capacity(WAL_HEADER_LEN + payload.len() + 4);
    frame.extend_from_slice(&WAL_FRAME_MAGIC);
    frame.extend_from_slice(&seq.to_le_bytes());
    frame.extend_from_slice(&op_count.to_le_bytes());
    frame.extend_from_slice(&payload_len.to_le_bytes());
    frame.extend_from_slice(&payload);
    let checksum = crc32c(&frame);
    frame.extend_from_slice(&checksum.to_le_bytes());
    Ok(frame)
}

/// Decodes one CRC32C-framed WAL commit record starting at `bytes[0]`.
/// Returns `Ok(Some((seq, ops, consumed_bytes)))`, `Ok(None)` if incomplete/torn/corrupt at tail.
pub fn decode_wal_frame(bytes: &[u8]) -> Option<(u64, Vec<WalOp>, usize)> {
    if bytes.len() < WAL_HEADER_LEN + 4 {
        return None;
    }
    if bytes[..4] != WAL_FRAME_MAGIC {
        return None;
    }
    let seq = u64::from_le_bytes(bytes[4..12].try_into().ok()?);
    let op_count = u32::from_le_bytes(bytes[12..16].try_into().ok()?) as usize;
    if op_count == 0 {
        return None;
    }
    let payload_len = u32::from_le_bytes(bytes[16..20].try_into().ok()?) as usize;
    let body_end = WAL_HEADER_LEN.checked_add(payload_len)?;
    let frame_end = body_end.checked_add(4)?;
    if bytes.len() < frame_end {
        return None;
    }
    let expected_crc = u32::from_le_bytes(bytes[body_end..frame_end].try_into().ok()?);
    if crc32c(&bytes[..body_end]) != expected_crc {
        return None;
    }
    let mut cur = &bytes[WAL_HEADER_LEN..body_end];
    let mut ops = Vec::with_capacity(op_count.min(1024));
    for _ in 0..op_count {
        let tag = *cur.first()?;
        cur = &cur[1..];
        let tlen = u16::from_le_bytes(cur.get(..2)?.try_into().ok()?) as usize;
        cur = &cur[2..];
        let table = std::str::from_utf8(cur.get(..tlen)?).ok()?.to_owned();
        cur = &cur[tlen..];
        let klen = u32::from_le_bytes(cur.get(..4)?.try_into().ok()?) as usize;
        cur = &cur[4..];
        let key = cur.get(..klen)?.to_vec();
        cur = &cur[klen..];
        match tag {
            0x01 => {
                let vlen = u32::from_le_bytes(cur.get(..4)?.try_into().ok()?) as usize;
                cur = &cur[4..];
                let value = cur.get(..vlen)?.to_vec();
                cur = &cur[vlen..];
                ops.push(WalOp::Put { table, key, value });
            }
            0x02 => ops.push(WalOp::Delete { table, key }),
            _ => return None,
        }
    }
    if !cur.is_empty() {
        return None;
    }
    Some((seq, ops, frame_end))
}

/// Abstract durable file storage backing [`crate::Store`].
pub trait StoreFs {
    /// Returns whether `name` currently exists.
    fn exists(&self, name: &str) -> bool;
    /// Returns current logical byte length of `name` (`0` if absent).
    fn file_len(&self, name: &str) -> Result<u64, StoreError>;
    /// Reads exactly `len` bytes from `name` starting at `offset`.
    fn read_range(&self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, StoreError>;
    /// Reads all bytes of `name` (empty `Vec` if absent).
    fn read_all(&self, name: &str) -> Result<Vec<u8>, StoreError> {
        if !self.exists(name) {
            return Ok(Vec::new());
        }
        let len = usize::try_from(self.file_len(name)?)
            .map_err(|_| StoreError::Io("file exceeds addressable memory".into()))?;
        self.read_range(name, 0, len)
    }
    /// Appends `data` to `name` (may remain volatile until [`Self::sync`]).
    fn append(&mut self, name: &str, data: &[u8]) -> Result<(), StoreError>;
    /// Atomically replaces `name` with `data` (temp file + sync + rename + dir sync).
    fn write_atomic(&mut self, name: &str, data: &[u8]) -> Result<(), StoreError>;
    /// Truncates `name` to `len` bytes.
    fn truncate(&mut self, name: &str, len: u64) -> Result<(), StoreError>;
    /// Durably flushes `name` to stable storage.
    fn sync(&mut self, name: &str) -> Result<(), StoreError>;
}

/// Real OS-directory storage backend using `fsync` + atomic temp-file rename.
#[derive(Clone, Debug)]
pub struct OsStoreFs {
    root: PathBuf,
}

impl OsStoreFs {
    /// Creates (if missing), cleans orphan checkpoint temps, and wraps a real directory at `root`.
    pub fn open(root: &Path) -> Result<Self, StoreError> {
        fs::create_dir_all(root).map_err(|e| StoreError::Io(e.to_string()))?;
        let this = Self {
            root: root.to_path_buf(),
        };
        if let Ok(rd) = fs::read_dir(root) {
            let mut removed = false;
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') && name.ends_with(".tmp") {
                    let _ = fs::remove_file(entry.path());
                    removed = true;
                }
            }
            if removed {
                this.sync_dir()?;
            }
        }
        Ok(this)
    }

    /// Returns the root directory path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn sync_dir(&self) -> Result<(), StoreError> {
        #[cfg(unix)]
        {
            let dir = File::open(&self.root).map_err(|e| StoreError::Io(e.to_string()))?;
            dir.sync_all().map_err(|e| StoreError::Io(e.to_string()))?;
        }
        Ok(())
    }
}

impl StoreFs for OsStoreFs {
    fn exists(&self, name: &str) -> bool {
        self.path(name).is_file()
    }

    fn file_len(&self, name: &str) -> Result<u64, StoreError> {
        let p = self.path(name);
        if !p.exists() {
            return Ok(0);
        }
        fs::metadata(p)
            .map(|m| m.len())
            .map_err(|e| StoreError::Io(e.to_string()))
    }

    fn read_range(&self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, StoreError> {
        #[cfg(not(unix))]
        let mut f = File::open(self.path(name)).map_err(|e| StoreError::Io(e.to_string()))?;
        #[cfg(unix)]
        let f = File::open(self.path(name)).map_err(|e| StoreError::Io(e.to_string()))?;
        let mut buf = vec![0u8; len];
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            f.read_exact_at(&mut buf, offset)
                .map_err(|e| StoreError::Io(e.to_string()))?;
        }
        #[cfg(not(unix))]
        {
            f.seek(SeekFrom::Start(offset))
                .map_err(|e| StoreError::Io(e.to_string()))?;
            f.read_exact(&mut buf)
                .map_err(|e| StoreError::Io(e.to_string()))?;
        }
        Ok(buf)
    }

    fn append(&mut self, name: &str, data: &[u8]) -> Result<(), StoreError> {
        let path = self.path(name);
        let existed = path.exists();
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(map_io_err)?;
        if !existed {
            // Persist the directory entry immediately even if the subsequent write fails partially.
            self.sync_dir()?;
        }
        f.write_all(data).map_err(map_io_err)?;
        Ok(())
    }

    fn write_atomic(&mut self, name: &str, data: &[u8]) -> Result<(), StoreError> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{name}.{}.{seq}.tmp", std::process::id());
        let tmp_path = self.path(&tmp_name);
        let dst_path = self.path(name);
        let res = (|| {
            let mut f = File::create(&tmp_path).map_err(map_io_err)?;
            f.write_all(data).map_err(map_io_err)?;
            f.sync_all().map_err(map_io_err)?;
            drop(f);
            fs::rename(&tmp_path, &dst_path).map_err(map_io_err)?;
            self.sync_dir()
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        res
    }

    fn truncate(&mut self, name: &str, len: u64) -> Result<(), StoreError> {
        let p = self.path(name);
        if !p.exists() && len == 0 {
            return Ok(());
        }
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(p)
            .map_err(map_io_err)?;
        f.set_len(len).map_err(map_io_err)?;
        Ok(())
    }

    fn sync(&mut self, name: &str) -> Result<(), StoreError> {
        let p = self.path(name);
        if !p.exists() {
            return Ok(());
        }
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(p)
            .map_err(map_io_err)?;
        f.sync_all().map_err(map_io_err)
    }
}

fn map_io_err(e: std::io::Error) -> StoreError {
    if e.raw_os_error() == Some(28) {
        StoreError::NoSpace(e.to_string())
    } else {
        StoreError::Io(e.to_string())
    }
}

/// Deterministic crash-injecting in-memory filesystem separating durable vs volatile state.
#[derive(Clone, Debug, Default)]
pub struct MemStoreFs {
    committed: BTreeMap<String, Vec<u8>>,
    pending: BTreeMap<String, Vec<u8>>,
    /// If set, next append fails with [`StoreError::NoSpace`] after writing this many partial bytes.
    pub enospc_partial_bytes: Option<usize>,
    /// If true, next `sync` fails with [`StoreError::Io`].
    pub fail_next_sync: bool,
    /// If true, next `truncate` fails with [`StoreError::Io`] (models ambiguous commit outcome).
    pub fail_next_truncate: bool,
    /// If true, next `write_atomic` fails with [`StoreError::NoSpace`].
    pub fail_next_atomic: bool,
    /// If true, records crash-cut disk images at every physical write/sync/rename/truncate step.
    pub record_cuts: bool,
    cut_states: Vec<MemStoreFs>,
}

impl MemStoreFs {
    /// Creates an empty in-memory store filesystem.
    pub fn new() -> Self {
        Self::default()
    }

    /// Captures durable `committed` disk state with an optional torn unsynced WAL prefix or orphan tmp file.
    fn capture_cut(&mut self, wal_override: Option<Vec<u8>>, orphan_tmp: Option<(String, Vec<u8>)>) {
        if !self.record_cuts {
            return;
        }
        let mut disk = self.committed.clone();
        if let Some(wal) = wal_override {
            disk.insert("wal.log".to_owned(), wal);
        }
        if let Some((tname, tbytes)) = orphan_tmp {
            disk.insert(tname, tbytes);
        }
        self.cut_states.push(Self {
            committed: disk.clone(),
            pending: disk,
            enospc_partial_bytes: None,
            fail_next_sync: false,
            fail_next_truncate: false,
            fail_next_atomic: false,
            record_cuts: false,
            cut_states: Vec::new(),
        });
    }

    /// Drains all simulated power-cut disk images captured since the last call.
    pub fn take_cut_states(&mut self) -> Vec<MemStoreFs> {
        std::mem::take(&mut self.cut_states)
    }

    /// Removes any orphan temporary files matching `.*.tmp` (simulating `OsStoreFs::open` cleanup).
    pub fn cleanup_orphan_temps(&mut self) -> Vec<String> {
        let keys: Vec<String> = self
            .pending
            .keys()
            .filter(|k| k.starts_with('.') && k.ends_with(".tmp"))
            .cloned()
            .collect();
        for k in &keys {
            self.pending.remove(k);
            self.committed.remove(k);
        }
        keys
    }

    /// Simulates immediate `SIGKILL` / power loss: drops all unsynced writes and optionally
    /// retains only `keep_unsynced_prefix` torn bytes of `wal.log`.
    pub fn simulate_sigkill(&mut self, keep_wal_torn_bytes: Option<usize>) {
        let torn = keep_wal_torn_bytes.and_then(|extra| {
            let committed_len = self.committed.get("wal.log").map_or(0, Vec::len);
            let pending = self.pending.get("wal.log")?;
            if pending.len() <= committed_len {
                return None;
            }
            let end = committed_len.saturating_add(extra).min(pending.len());
            Some(pending[..end].to_vec())
        });
        self.pending = self.committed.clone();
        if let Some(bytes) = torn {
            self.committed.insert("wal.log".to_owned(), bytes.clone());
            self.pending.insert("wal.log".to_owned(), bytes);
        }
        self.enospc_partial_bytes = None;
        self.fail_next_sync = false;
        self.fail_next_truncate = false;
        self.fail_next_atomic = false;
    }

    /// Flips one byte at `offset_from_end` from the end of durable `name` to simulate corruption.
    pub fn corrupt_from_end(&mut self, name: &str, offset_from_end: usize) {
        for map in [&mut self.committed, &mut self.pending] {
            if let Some(buf) = map.get_mut(name) {
                if offset_from_end > 0 && offset_from_end <= buf.len() {
                    let idx = buf.len() - offset_from_end;
                    buf[idx] ^= 0xa5;
                }
            }
        }
    }

    /// Directly truncates durable bytes of `name` to `len` (simulating lost trailing sectors).
    pub fn force_truncate_committed(&mut self, name: &str, len: usize) {
        for map in [&mut self.committed, &mut self.pending] {
            if let Some(buf) = map.get_mut(name) {
                buf.truncate(len);
            }
        }
    }
}

impl StoreFs for MemStoreFs {
    fn exists(&self, name: &str) -> bool {
        self.pending.contains_key(name)
    }

    fn file_len(&self, name: &str) -> Result<u64, StoreError> {
        Ok(self.pending.get(name).map_or(0, |b| b.len() as u64))
    }

    fn read_range(&self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, StoreError> {
        let Some(buf) = self.pending.get(name) else {
            return Err(StoreError::Io(format!("missing file `{name}`")));
        };
        let start = usize::try_from(offset).map_err(|_| StoreError::Io("offset overflow".into()))?;
        let end = start
            .checked_add(len)
            .ok_or_else(|| StoreError::Io("range overflow".into()))?;
        let slice = buf
            .get(start..end)
            .ok_or_else(|| StoreError::Io(format!("short read on `{name}`")))?;
        Ok(slice.to_vec())
    }

    fn append(&mut self, name: &str, data: &[u8]) -> Result<(), StoreError> {
        if let Some(partial) = self.enospc_partial_bytes.take() {
            let take = partial.min(data.len());
            self.pending
                .entry(name.to_owned())
                .or_default()
                .extend_from_slice(&data[..take]);
            if self.record_cuts && name == "wal.log" {
                let w = self.pending.get(name).cloned().unwrap_or_default();
                self.capture_cut(Some(w), None);
            }
            return Err(StoreError::NoSpace("simulated ENOSPC on append".into()));
        }
        self.pending
            .entry(name.to_owned())
            .or_default()
            .extend_from_slice(data);
        if self.record_cuts && name == "wal.log" && !data.is_empty() {
            let base_len = self.committed.get(name).map_or(0, Vec::len);
            let full = self.pending.get(name).cloned().unwrap_or_default();
            // Capture pre-write, torn-byte prefix cuts, and unsynced full-frame cut.
            self.capture_cut(None, None);
            let mid = data.len() / 2;
            for extra in [1usize, mid, data.len().saturating_sub(1), data.len()] {
                let end = base_len.saturating_add(extra).min(full.len());
                if end > base_len {
                    self.capture_cut(Some(full[..end].to_vec()), None);
                }
            }
        }
        Ok(())
    }

    fn write_atomic(&mut self, name: &str, data: &[u8]) -> Result<(), StoreError> {
        if self.fail_next_atomic {
            self.fail_next_atomic = false;
            if self.record_cuts {
                let half = &data[..data.len() / 2];
                self.capture_cut(None, Some((format!(".{name}.1.tmp"), half.to_vec())));
            }
            return Err(StoreError::NoSpace("simulated ENOSPC on checkpoint".into()));
        }
        if self.record_cuts {
            let tmp = format!(".{name}.1.tmp");
            // 1. Partial temp write before sync (old target survives, orphan tmp present).
            self.capture_cut(None, Some((tmp.clone(), data[..data.len() / 2].to_vec())));
            // 2. Full temp written & synced before rename (old target survives, orphan tmp present).
            self.capture_cut(None, Some((tmp, data.to_vec())));
            // 3. Atomic rename completed before dir_sync (either old or new target survives).
            self.capture_cut(None, None);
        }
        self.pending.insert(name.to_owned(), data.to_vec());
        self.committed.insert(name.to_owned(), data.to_vec());
        if self.record_cuts {
            // 4. Dir sync completed (new target durable, zero temp files).
            self.capture_cut(None, None);
        }
        Ok(())
    }

    fn truncate(&mut self, name: &str, len: u64) -> Result<(), StoreError> {
        if self.fail_next_truncate {
            self.fail_next_truncate = false;
            return Err(StoreError::Io("simulated I/O error on truncate".into()));
        }
        if self.record_cuts {
            // Power cut before truncate becomes durable.
            self.capture_cut(None, None);
        }
        let target = usize::try_from(len).map_err(|_| StoreError::Io("len overflow".into()))?;
        self.pending
            .entry(name.to_owned())
            .or_default()
            .truncate(target);
        Ok(())
    }

    fn sync(&mut self, name: &str) -> Result<(), StoreError> {
        if self.fail_next_sync {
            self.fail_next_sync = false;
            return Err(StoreError::Io("simulated I/O error on fsync".into()));
        }
        if let Some(buf) = self.pending.get(name) {
            self.committed.insert(name.to_owned(), buf.clone());
        }
        if self.record_cuts {
            self.capture_cut(None, None);
        }
        Ok(())
    }
}
