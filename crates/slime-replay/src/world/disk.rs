//! Crash-consistent simulated POSIX-like disk modeled with explicit inodes,
//! volatile page cache vs `fsync`ed durable data, and separate live vs
//! `sync_dir`-committed directory mappings.

use std::collections::BTreeMap;

use crate::prop::SeededRng;

/// Hard per-file size cap preventing runaway simulation allocations (16 MiB).
pub const MAX_DISK_FILE_BYTES: usize = 16 * 1024 * 1024;
/// Hard per-disk file count cap.
pub const MAX_DISK_FILES: usize = 1_024;

/// Disk operation errors returned by [`SimDisk`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskError {
    NotFound(String),
    NoSpace(String),
    IoError(String),
    LimitExceeded(String),
}

/// Active fault state attached to one node's [`SimDisk`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiskFaultState {
    pub enospc: bool,
    pub eio_read: bool,
    pub eio_write: bool,
    /// When `true`, next `crash()` may persist a torn prefix or reordered unflushed writes.
    pub torn_write_on_crash: bool,
    /// When `true`, next read (or `inject_bit_rot`) flips one bit silently.
    pub bit_rot_armed: bool,
    /// Simulated stall latency added on `fsync` / `sync_dir` calls.
    pub fsync_stall_ns: u64,
}

/// Diagnostic summary returned by [`SimDisk::crash`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CrashSummary {
    pub files_reverted: usize,
    pub files_torn: usize,
    pub unsynced_creates_lost: usize,
    pub unsynced_renames_reverted: usize,
    pub unsynced_removes_restored: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingChunk {
    offset: usize,
    bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiskFile {
    /// Bytes guaranteed durable across power loss (`fsync`ed).
    durable: Vec<u8>,
    /// Current live bytes seen by reads before a crash (volatile page cache).
    page_cache: Vec<u8>,
    /// Individual unflushed write chunks since the last `fsync`.
    unflushed: Vec<PendingChunk>,
    /// True when the file has been truncated since last `fsync`.
    pending_truncate: Option<usize>,
}

impl DiskFile {
    fn empty() -> Self {
        Self {
            durable: Vec::new(),
            page_cache: Vec::new(),
            unflushed: Vec::new(),
            pending_truncate: None,
        }
    }

    fn is_dirty(&self) -> bool {
        self.pending_truncate.is_some()
            || !self.unflushed.is_empty()
            || self.page_cache != self.durable
    }
}

/// Per-node simulated POSIX-like disk enforcing explicit `fsync` + `sync_dir` durability.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SimDisk {
    next_inode: u64,
    /// Inode table storing volatile page cache and durable `fsync`ed bytes.
    inodes: BTreeMap<u64, DiskFile>,
    /// Live directory entries visible to the running OS/service.
    live_dir: BTreeMap<String, u64>,
    /// Durable directory entries committed by `sync_dir()`.
    durable_dir: BTreeMap<String, u64>,
    /// Active fault injection state.
    pub faults: DiskFaultState,
    /// Cumulative telemetry.
    pub write_ops: u64,
    pub read_ops: u64,
    pub sync_ops: u64,
    pub error_ops: u64,
    pub torn_events: u64,
    pub bit_rot_events: u64,
    /// Optional total disk quota in bytes (`None` = unlimited up to `MAX_DISK_FILE_BYTES`).
    pub quota_bytes: Option<usize>,
}

impl SimDisk {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_quota(quota_bytes: usize) -> Self {
        Self {
            quota_bytes: Some(quota_bytes),
            ..Self::default()
        }
    }

    fn alloc_inode(&mut self) -> u64 {
        let id = self.next_inode;
        self.next_inode = self.next_inode.wrapping_add(1);
        self.inodes.insert(id, DiskFile::empty());
        id
    }

    fn gc_unreferenced_inodes(&mut self) {
        let live = &self.live_dir;
        let dur = &self.durable_dir;
        self.inodes
            .retain(|id, _| live.values().any(|v| v == id) || dur.values().any(|v| v == id));
    }

    pub fn exists(&self, path: &str) -> bool {
        self.live_dir.contains_key(path)
    }

    pub fn list_files(&self) -> Vec<String> {
        self.live_dir.keys().cloned().collect()
    }

    pub fn total_live_bytes(&self) -> usize {
        self.live_dir
            .values()
            .filter_map(|id| self.inodes.get(id))
            .map(|f| f.page_cache.len())
            .sum()
    }

    pub fn total_durable_bytes(&self) -> usize {
        self.durable_dir
            .values()
            .filter_map(|id| self.inodes.get(id))
            .map(|f| f.durable.len())
            .sum()
    }

    pub fn file_len(&self, path: &str) -> Option<usize> {
        let id = self.live_dir.get(path)?;
        self.inodes.get(id).map(|f| f.page_cache.len())
    }

    /// Reads the raw durable bytes bypassing page cache and fault flags (for oracle checks).
    pub fn oracle_durable_bytes(&self, path: &str) -> Option<&[u8]> {
        let id = self.durable_dir.get(path)?;
        self.inodes.get(id).map(|f| f.durable.as_slice())
    }

    /// Reads live bytes from `path` (subject to `eio_read` and `bit_rot_armed`).
    pub fn read_all(&mut self, path: &str) -> Result<Vec<u8>, DiskError> {
        self.read_ops = self.read_ops.saturating_add(1);
        if self.faults.eio_read {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::IoError(format!("EIO reading {path}")));
        }
        let id = *self
            .live_dir
            .get(path)
            .ok_or_else(|| DiskError::NotFound(path.to_owned()))?;
        let file = self
            .inodes
            .get_mut(&id)
            .ok_or_else(|| DiskError::NotFound(path.to_owned()))?;
        let mut out = file.page_cache.clone();
        if self.faults.bit_rot_armed && !out.is_empty() {
            self.faults.bit_rot_armed = false;
            let idx = out.len() / 2;
            out[idx] ^= 0x04;
            file.page_cache[idx] ^= 0x04;
            if idx < file.durable.len() {
                file.durable[idx] ^= 0x04;
            }
            self.bit_rot_events = self.bit_rot_events.saturating_add(1);
        }
        Ok(out)
    }

    /// Silently flips one bit in the durable bytes of `path` (if non-empty).
    pub fn inject_bit_rot(&mut self, path: &str, rng: &mut SeededRng) -> bool {
        let Some(&id) = self.live_dir.get(path) else {
            return false;
        };
        let Some(file) = self.inodes.get_mut(&id) else {
            return false;
        };
        if file.durable.is_empty() {
            return false;
        }
        let idx = rng.gen_range_usize(file.durable.len());
        let bit = 1u8 << (rng.next_u64() % 8);
        file.durable[idx] ^= bit;
        if idx < file.page_cache.len() {
            file.page_cache[idx] ^= bit;
        }
        self.bit_rot_events = self.bit_rot_events.saturating_add(1);
        true
    }

    /// Appends `data` to `path` (volatile until `fsync`). Returns byte offset written.
    pub fn append(&mut self, path: &str, data: &[u8]) -> Result<usize, DiskError> {
        let offset = self.file_len(path).unwrap_or(0);
        self.write_at(path, offset, data)?;
        Ok(offset)
    }

    /// Writes `data` at `offset` in `path` (volatile until `fsync`).
    pub fn write_at(&mut self, path: &str, offset: usize, data: &[u8]) -> Result<(), DiskError> {
        self.write_ops = self.write_ops.saturating_add(1);
        if self.faults.eio_write {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::IoError(format!("EIO writing {path}")));
        }
        let end = offset
            .checked_add(data.len())
            .ok_or_else(|| DiskError::LimitExceeded(format!("offset overflow on {path}")))?;
        if end > MAX_DISK_FILE_BYTES {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::LimitExceeded(format!(
                "{path} exceeds {MAX_DISK_FILE_BYTES} B cap"
            )));
        }
        let existing_len = self.file_len(path).unwrap_or(0);
        let growth = end.saturating_sub(existing_len);
        let quota_hit = self
            .quota_bytes
            .is_some_and(|q| self.total_live_bytes().saturating_add(growth) > q);
        if self.faults.enospc || quota_hit {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::NoSpace(format!("ENOSPC writing {path}")));
        }
        let id = if let Some(&id) = self.live_dir.get(path) {
            id
        } else {
            if self.live_dir.len() >= MAX_DISK_FILES {
                self.error_ops = self.error_ops.saturating_add(1);
                return Err(DiskError::LimitExceeded("too many files on SimDisk".to_owned()));
            }
            let id = self.alloc_inode();
            self.live_dir.insert(path.to_owned(), id);
            id
        };
        let entry = self
            .inodes
            .get_mut(&id)
            .ok_or_else(|| DiskError::NotFound(path.to_owned()))?;
        if end > entry.page_cache.len() {
            entry.page_cache.resize(end, 0);
        }
        entry.page_cache[offset..end].copy_from_slice(data);
        entry.unflushed.push(PendingChunk {
            offset,
            bytes: data.to_vec(),
        });
        Ok(())
    }

    /// Replaces the live contents of `path` (non-atomic overwrite; volatile until `fsync`).
    pub fn write_truncate(&mut self, path: &str, data: &[u8]) -> Result<(), DiskError> {
        self.write_ops = self.write_ops.saturating_add(1);
        if self.faults.eio_write {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::IoError(format!("EIO writing {path}")));
        }
        if data.len() > MAX_DISK_FILE_BYTES {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::LimitExceeded(format!(
                "{path} exceeds {MAX_DISK_FILE_BYTES} B cap"
            )));
        }
        let existing_len = self.file_len(path).unwrap_or(0);
        let growth = data.len().saturating_sub(existing_len);
        let quota_hit = self
            .quota_bytes
            .is_some_and(|q| self.total_live_bytes().saturating_add(growth) > q);
        if self.faults.enospc || quota_hit {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::NoSpace(format!("ENOSPC writing {path}")));
        }
        let id = if let Some(&id) = self.live_dir.get(path) {
            id
        } else {
            if self.live_dir.len() >= MAX_DISK_FILES {
                self.error_ops = self.error_ops.saturating_add(1);
                return Err(DiskError::LimitExceeded("too many files on SimDisk".to_owned()));
            }
            let id = self.alloc_inode();
            self.live_dir.insert(path.to_owned(), id);
            id
        };
        let entry = self
            .inodes
            .get_mut(&id)
            .ok_or_else(|| DiskError::NotFound(path.to_owned()))?;
        entry.page_cache = data.to_vec();
        entry.pending_truncate = Some(data.len());
        entry.unflushed.clear();
        if !data.is_empty() {
            entry.unflushed.push(PendingChunk {
                offset: 0,
                bytes: data.to_vec(),
            });
        }
        Ok(())
    }

    /// Truncates `path` to `new_len` bytes (volatile until `fsync`).
    pub fn truncate(&mut self, path: &str, new_len: usize) -> Result<(), DiskError> {
        if self.faults.eio_write {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::IoError(format!("EIO truncating {path}")));
        }
        let id = *self
            .live_dir
            .get(path)
            .ok_or_else(|| DiskError::NotFound(path.to_owned()))?;
        let entry = self
            .inodes
            .get_mut(&id)
            .ok_or_else(|| DiskError::NotFound(path.to_owned()))?;
        entry.page_cache.truncate(new_len);
        entry.pending_truncate = Some(new_len);
        entry.unflushed.clear();
        Ok(())
    }

    /// Flushes `path`'s volatile page cache to durable storage. Returns stall latency (ns).
    pub fn fsync(&mut self, path: &str) -> Result<u64, DiskError> {
        self.sync_ops = self.sync_ops.saturating_add(1);
        if self.faults.eio_write {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::IoError(format!("EIO fsyncing {path}")));
        }
        let id = *self
            .live_dir
            .get(path)
            .ok_or_else(|| DiskError::NotFound(path.to_owned()))?;
        let entry = self
            .inodes
            .get_mut(&id)
            .ok_or_else(|| DiskError::NotFound(path.to_owned()))?;
        entry.durable = entry.page_cache.clone();
        entry.unflushed.clear();
        entry.pending_truncate = None;
        Ok(self.faults.fsync_stall_ns)
    }

    /// Renames `src` -> `dst` in the live directory (requires `sync_dir` to survive crash).
    pub fn rename(&mut self, src: &str, dst: &str) -> Result<(), DiskError> {
        if self.faults.eio_write {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::IoError(format!("EIO renaming {src} -> {dst}")));
        }
        let id = self
            .live_dir
            .remove(src)
            .ok_or_else(|| DiskError::NotFound(src.to_owned()))?;
        self.live_dir.insert(dst.to_owned(), id);
        self.gc_unreferenced_inodes();
        Ok(())
    }

    /// Removes `path` from the live directory (requires `sync_dir` to persist across crash).
    pub fn remove(&mut self, path: &str) -> Result<(), DiskError> {
        if self.faults.eio_write {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::IoError(format!("EIO removing {path}")));
        }
        if self.live_dir.remove(path).is_none() {
            return Err(DiskError::NotFound(path.to_owned()));
        }
        self.gc_unreferenced_inodes();
        Ok(())
    }

    /// Commits directory metadata (creates, renames, removes) to durable storage.
    pub fn sync_dir(&mut self) -> Result<u64, DiskError> {
        self.sync_ops = self.sync_ops.saturating_add(1);
        if self.faults.eio_write {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::IoError("EIO sync_dir".to_owned()));
        }
        self.durable_dir = self.live_dir.clone();
        self.gc_unreferenced_inodes();
        Ok(self.faults.fsync_stall_ns)
    }

    /// Convenience helper implementing safe POSIX atomic file replacement:
    /// writes `tmp`, `fsync(tmp)`, `rename(tmp, path)`, `sync_dir()`.
    pub fn write_atomic(&mut self, path: &str, data: &[u8]) -> Result<u64, DiskError> {
        self.write_ops = self.write_ops.saturating_add(1);
        if self.faults.eio_write {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::IoError(format!("EIO writing {path}")));
        }
        if data.len() > MAX_DISK_FILE_BYTES {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::LimitExceeded(format!(
                "{path} exceeds {MAX_DISK_FILE_BYTES} B cap"
            )));
        }
        let tmp = format!("{path}.tmp");
        let existing_tmp = self.file_len(&tmp).unwrap_or(0);
        let growth = data.len().saturating_sub(existing_tmp);
        let quota_hit = self
            .quota_bytes
            .is_some_and(|q| self.total_live_bytes().saturating_add(growth) > q);
        if self.faults.enospc || quota_hit {
            self.error_ops = self.error_ops.saturating_add(1);
            return Err(DiskError::NoSpace(format!("ENOSPC writing {path}")));
        }
        let tmp_id = if let Some(&id) = self.live_dir.get(&tmp) {
            id
        } else {
            if self.live_dir.len() >= MAX_DISK_FILES {
                self.error_ops = self.error_ops.saturating_add(1);
                return Err(DiskError::LimitExceeded("too many files on SimDisk".to_owned()));
            }
            let id = self.alloc_inode();
            self.live_dir.insert(tmp.clone(), id);
            id
        };
        if let Some(entry) = self.inodes.get_mut(&tmp_id) {
            entry.page_cache = data.to_vec();
            entry.durable = entry.page_cache.clone();
            entry.unflushed.clear();
            entry.pending_truncate = None;
        }
        self.live_dir.remove(&tmp);
        self.live_dir.insert(path.to_owned(), tmp_id);
        self.durable_dir = self.live_dir.clone();
        self.gc_unreferenced_inodes();
        self.sync_ops = self.sync_ops.saturating_add(2);
        let stall = self.faults.fsync_stall_ns;
        Ok(stall.saturating_add(stall))
    }

    /// Clears transient I/O errors while keeping durable files intact.
    pub fn heal_faults(&mut self) {
        self.faults.enospc = false;
        self.faults.eio_read = false;
        self.faults.eio_write = false;
        self.faults.fsync_stall_ns = 0;
        self.faults.torn_write_on_crash = false;
        self.faults.bit_rot_armed = false;
    }

    /// Simulates immediate power loss (`SIGKILL` / power cut):
    /// - Reverts the entire directory mapping back to `durable_dir` (POSIX semantics).
    /// - Drops unflushed writes OR persists torn prefixes / reordered chunks when armed.
    pub fn crash(&mut self, rng: &mut SeededRng) -> CrashSummary {
        let mut summary = CrashSummary::default();

        for path in self.live_dir.keys() {
            if !self.durable_dir.contains_key(path) {
                summary.unsynced_creates_lost += 1;
            }
        }
        for (path, &dur_id) in &self.durable_dir {
            match self.live_dir.get(path) {
                None => summary.unsynced_removes_restored += 1,
                Some(&live_id) if live_id != dur_id => summary.unsynced_renames_reverted += 1,
                Some(_) => {}
            }
        }

        // Atomically restore the directory mapping to the last sync_dir() snapshot.
        self.live_dir = self.durable_dir.clone();
        self.gc_unreferenced_inodes();

        // Apply unflushed loss or torn/reordered partial persistence on surviving inodes.
        let torn_enabled = self.faults.torn_write_on_crash;
        for file in self.inodes.values_mut() {
            if !file.is_dirty() {
                continue;
            }
            let unflushed = std::mem::take(&mut file.unflushed);
            file.pending_truncate = None;
            if torn_enabled && !unflushed.is_empty() {
                let mode = rng.next_u64() % 2;
                if mode == 0 || unflushed.len() == 1 {
                    let ch = &unflushed[0];
                    if !ch.bytes.is_empty() {
                        let keep = if ch.bytes.len() == 1 {
                            1
                        } else {
                            1 + rng.gen_range_usize(ch.bytes.len() - 1)
                        };
                        let end = ch.offset.saturating_add(keep);
                        if end > file.durable.len() {
                            file.durable.resize(end, 0);
                        }
                        file.durable[ch.offset..end].copy_from_slice(&ch.bytes[..keep]);
                        file.durable[end - 1] ^= 0x5a;
                        self.torn_events = self.torn_events.saturating_add(1);
                        summary.files_torn += 1;
                    }
                } else {
                    let ch = &unflushed[unflushed.len() - 1];
                    let end = ch.offset.saturating_add(ch.bytes.len());
                    if end > file.durable.len() {
                        file.durable.resize(end, 0);
                    }
                    file.durable[ch.offset..end].copy_from_slice(&ch.bytes);
                    self.torn_events = self.torn_events.saturating_add(1);
                    summary.files_torn += 1;
                }
            }
            file.page_cache = file.durable.clone();
            summary.files_reverted += 1;
        }
        summary
    }
}
