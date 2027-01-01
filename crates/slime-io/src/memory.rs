//! Zero-syscall deterministic in-memory capability providers (`Fs.Memory`, `Net.Loopback`,
//! `Clock.Fixed`, `Env.Memory`, `Args.Memory`, `Console.Capture`, `StubProcess`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use std::net::{IpAddr, Ipv4Addr};

use crate::{
    fnv1a64, is_forbidden_resolved_ip, normalize_hostname, parse_host_ip_literal, parse_ip_port,
    validate_rooted_relative, ArgsCap, CancelToken, ClockCap, ConsoleCap, Deadline, EnvCap,
    FileHandle, FileMeta, FsCap, FsGrant, FsHandleCap, FsMetaToken, HandleTable, IoError,
    IoErrorKind, IoResult, ListenerHandle, ListenerId, NetCap, NetGrant, NetHandleCap, OpenMode,
    ProcessCap, ProcessOutput, SocketAddr, StreamHandle, StreamId, TimerId, UdpId,
};

#[derive(Clone, Debug)]
struct MemFile {
    data: Vec<u8>,
    inode: u64,
    mtime_ns: u64,
}

#[derive(Clone, Debug)]
struct OpenMemFile {
    path: String,
    mode: OpenMode,
    cursor: usize,
}

/// Deterministic virtual filesystem distinguishing committed vs uncommitted (`unsynced`)
/// state so `T17`/`T20` power-loss tests can drop or tear unsynced writes.
///
/// Also implements [`FsHandleCap`] with explicit [`FsGrant`] root containment,
/// symlink-escape blocking, generation-counted [`FileHandle`]s, and fault injection.
#[derive(Debug)]
pub struct MemFs {
    grant: FsGrant,
    committed_dirs: BTreeSet<String>,
    pending_dirs: BTreeSet<String>,
    committed_files: BTreeMap<String, MemFile>,
    pending_files: BTreeMap<String, MemFile>,
    pending_removed: BTreeSet<String>,
    symlinks: BTreeMap<String, String>,
    faults: BTreeMap<String, IoErrorKind>,
    handles: HandleTable<OpenMemFile>,
    next_inode: u64,
    clock_ns: u64,
}

impl Default for MemFs {
    /// Denies all ambient filesystem access by default.
    fn default() -> Self {
        Self::denied()
    }
}

impl MemFs {
    /// Creates an empty virtual filesystem rooted at `"/"` with a read-write root grant.
    pub fn new() -> Self {
        Self::with_grant(FsGrant::rooted_rw("/"))
    }

    /// Creates a virtual filesystem with ambient access denied by default.
    pub fn denied() -> Self {
        Self::with_grant(FsGrant::Denied)
    }

    /// Creates a virtual filesystem enforcing `grant`.
    pub fn with_grant(grant: FsGrant) -> Self {
        let max_handles = match &grant {
            FsGrant::Denied => 1,
            FsGrant::Rooted {
                max_open_handles, ..
            } => (*max_open_handles).max(1),
        };
        let mut committed_dirs = BTreeSet::new();
        committed_dirs.insert("/".to_owned());
        Self {
            grant,
            committed_dirs,
            pending_dirs: BTreeSet::new(),
            committed_files: BTreeMap::new(),
            pending_files: BTreeMap::new(),
            pending_removed: BTreeSet::new(),
            symlinks: BTreeMap::new(),
            faults: BTreeMap::new(),
            handles: HandleTable::new(max_handles),
            next_inode: 1,
            clock_ns: 1_000,
        }
    }

    /// Registers a virtual symlink (relative to the active grant root) so symlink-escape checks match OS.
    pub fn create_symlink(&mut self, link: &str, target: &str) -> IoResult<()> {
        let (norm, _) = self.check_fs_cap_path(link, true)?;
        self.symlinks.insert(norm, target.to_owned());
        Ok(())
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

    fn resolve_rooted(&self, raw: &str, write: bool) -> IoResult<(String, usize)> {
        let (readonly, max_file_bytes) = match &self.grant {
            FsGrant::Denied => {
                return Err(IoError::new(
                    IoErrorKind::PermissionDenied,
                    "Fs grant denied",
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
        let parts = validate_rooted_relative(raw)?;
        let mut acc = String::new();
        for seg in &parts {
            acc.push('/');
            acc.push_str(seg);
            if let Some(target) = self.symlinks.get(&acc) {
                return Err(IoError::new(
                    IoErrorKind::PathEscape,
                    format!("symlink rejected by rooted grant: {raw} -> {target}"),
                ));
            }
        }
        if acc.is_empty() {
            acc.push('/');
        }
        Ok((acc, max_file_bytes))
    }

    fn check_fs_cap_path(&self, raw: &str, write: bool) -> IoResult<(String, usize)> {
        let (root, readonly, max_file_bytes) = match &self.grant {
            FsGrant::Denied => {
                return Err(IoError::new(
                    IoErrorKind::PermissionDenied,
                    "Fs grant denied",
                ));
            }
            FsGrant::Rooted {
                root,
                readonly,
                max_file_bytes,
                ..
            } => (root, *readonly, *max_file_bytes),
        };
        if write && readonly {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "Fs grant is read-only",
            ));
        }
        if raw.bytes().any(|b| b == 0) {
            return Err(IoError::new(
                IoErrorKind::InvalidInput,
                "path contains NUL byte",
            ));
        }
        if raw.split(['/', '\\']).any(|seg| seg == "..") {
            return Err(IoError::new(
                IoErrorKind::PathEscape,
                format!("parent traversal '..' rejected by rooted grant: {raw}"),
            ));
        }
        let is_narrowed = root.as_os_str() != "/";
        if is_narrowed && (raw.starts_with('/') || raw.starts_with('\\')) {
            return Err(IoError::new(
                IoErrorKind::PathEscape,
                format!("absolute path rejected by narrowed grant: {raw}"),
            ));
        }
        let rel = normalize_path(raw);
        let full = if is_narrowed {
            let root_norm = normalize_path(&root.to_string_lossy());
            if rel == "/" {
                root_norm
            } else {
                format!("{}{}", root_norm.trim_end_matches('/'), rel)
            }
        } else {
            rel
        };
        let mut acc = String::new();
        for seg in full.split('/').filter(|s| !s.is_empty()) {
            acc.push('/');
            acc.push_str(seg);
            if let Some(target) = self.symlinks.get(&acc) {
                return Err(IoError::new(
                    IoErrorKind::PathEscape,
                    format!("symlink rejected by rooted grant: {raw} -> {target}"),
                ));
            }
        }
        if acc.is_empty() {
            acc.push('/');
        }
        Ok((acc, max_file_bytes))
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

    fn meta_for(&self, norm: &str) -> IoResult<FileMeta> {
        if let Some(f) = self.lookup_file(norm) {
            return Ok(FileMeta {
                token: FsMetaToken {
                    path_hash: fnv1a64(norm.as_bytes()),
                    dev_inode: f.inode,
                    size: f.data.len() as u64,
                    mtime_ns: f.mtime_ns,
                },
                is_dir: false,
                is_symlink: false,
            });
        }
        if self.dir_exists(norm) {
            return Ok(FileMeta {
                token: FsMetaToken {
                    path_hash: fnv1a64(norm.as_bytes()),
                    dev_inode: 0,
                    size: 0,
                    mtime_ns: self.clock_ns,
                },
                is_dir: true,
                is_symlink: false,
            });
        }
        Err(IoError::new(
            IoErrorKind::NotFound,
            format!("missing path {norm}"),
        ))
    }
}

impl FsHandleCap for MemFs {
    fn open_file(&mut self, path: &str, mode: OpenMode) -> IoResult<FileHandle> {
        if !mode.read && !mode.write && !mode.append {
            return Err(IoError::new(
                IoErrorKind::InvalidInput,
                "open mode must enable read, write, or append",
            ));
        }
        let need_write = mode.write || mode.create || mode.truncate || mode.append;
        let (norm, _) = self.resolve_rooted(path, need_write)?;
        self.take_fault(&norm)?;
        if let Some(parent) = parent_dir(&norm) {
            if !self.dir_exists(&parent) {
                return Err(IoError::new(
                    IoErrorKind::NotFound,
                    format!("missing parent dir {parent}"),
                ));
            }
        }
        let exists = self.lookup_file(&norm).is_some();
        if !exists {
            if !mode.create {
                return Err(IoError::new(
                    IoErrorKind::NotFound,
                    format!("missing file {norm}"),
                ));
            }
            let inode = self.next_inode;
            self.next_inode += 1;
            let mtime_ns = self.tick();
            self.pending_removed.remove(&norm);
            self.pending_files.insert(
                norm.clone(),
                MemFile {
                    data: Vec::new(),
                    inode,
                    mtime_ns,
                },
            );
        } else if mode.truncate {
            let inode = self.lookup_file(&norm).map(|f| f.inode).unwrap_or(0);
            let mtime_ns = self.tick();
            self.pending_files.insert(
                norm.clone(),
                MemFile {
                    data: Vec::new(),
                    inode,
                    mtime_ns,
                },
            );
        }
        let cursor = if mode.append {
            self.lookup_file(&norm).map(|f| f.data.len()).unwrap_or(0)
        } else {
            0
        };
        let id = self.handles.insert(OpenMemFile {
            path: norm,
            mode,
            cursor,
        })?;
        Ok(FileHandle(id))
    }

    fn read_file(&mut self, handle: FileHandle, buf: &mut [u8]) -> IoResult<usize> {
        let (path, cursor, allow_read) = {
            let h = self.handles.get(handle.0)?;
            (h.path.clone(), h.cursor, h.mode.read)
        };
        if !allow_read {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "file not opened for reading",
            ));
        }
        self.take_fault(&path)?;
        let f = self
            .lookup_file(&path)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, format!("missing file {path}")))?;
        if cursor >= f.data.len() || buf.is_empty() {
            return Ok(0);
        }
        let n = buf.len().min(f.data.len() - cursor);
        buf[..n].copy_from_slice(&f.data[cursor..cursor + n]);
        self.handles.get_mut(handle.0)?.cursor = cursor + n;
        Ok(n)
    }

    fn write_file(&mut self, handle: FileHandle, data: &[u8]) -> IoResult<usize> {
        let (path, cursor, allow_write, append) = {
            let h = self.handles.get(handle.0)?;
            (
                h.path.clone(),
                h.cursor,
                h.mode.write || h.mode.append,
                h.mode.append,
            )
        };
        if !allow_write {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "file not opened for writing",
            ));
        }
        let max_bytes = match &self.grant {
            FsGrant::Rooted { max_file_bytes, .. } => *max_file_bytes,
            FsGrant::Denied => {
                return Err(IoError::new(
                    IoErrorKind::PermissionDenied,
                    "Fs grant denied",
                ));
            }
        };
        self.take_fault(&path)?;
        let mut buf = self
            .lookup_file(&path)
            .map(|f| f.data.clone())
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, format!("missing file {path}")))?;
        let pos = if append { buf.len() } else { cursor };
        let end = pos.checked_add(data.len()).ok_or_else(|| {
            IoError::new(IoErrorKind::NoSpace, "file write length overflow")
        })?;
        if max_bytes > 0 && end > max_bytes {
            return Err(IoError::new(
                IoErrorKind::NoSpace,
                format!("write exceeds grant max_file_bytes ({max_bytes})"),
            ));
        }
        if buf.len() < end {
            buf.resize(end, 0);
        }
        buf[pos..end].copy_from_slice(data);
        let inode = self.lookup_file(&path).map(|f| f.inode).unwrap_or(0);
        let mtime_ns = self.tick();
        self.pending_removed.remove(&path);
        self.pending_files.insert(
            path,
            MemFile {
                data: buf,
                inode,
                mtime_ns,
            },
        );
        self.handles.get_mut(handle.0)?.cursor = end;
        Ok(data.len())
    }

    fn file_meta(&mut self, handle: FileHandle) -> IoResult<FileMeta> {
        let path = self.handles.get(handle.0)?.path.clone();
        self.meta_for(&path)
    }

    fn sync_file(&mut self, handle: FileHandle) -> IoResult<()> {
        let path = self.handles.get(handle.0)?.path.clone();
        self.sync(&path)
    }

    fn close_file(&mut self, handle: FileHandle) -> IoResult<()> {
        let entry = self.handles.remove(handle.0)?;
        self.take_fault(&format!("close:{}", entry.path))?;
        Ok(())
    }

    fn stat_path(&mut self, path: &str) -> IoResult<FileMeta> {
        let (norm, _) = self.resolve_rooted(path, false)?;
        self.take_fault(&norm)?;
        self.meta_for(&norm)
    }

    fn write_atomic_rooted(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        let (norm, max) = self.resolve_rooted(path, true)?;
        if self.dir_exists(&norm) {
            return Err(IoError::new(IoErrorKind::InvalidInput, "expected a file"));
        }
        if max != 0 && data.len() > max {
            return Err(IoError::new(IoErrorKind::NoSpace, "write exceeds grant"));
        }
        // No intermediate version is visible to a memory client.
        self.write(&norm, data)?;
        self.sync(&norm)
    }

    fn rename_rooted(&mut self, from: &str, to: &str) -> IoResult<()> {
        let (nf, _) = self.resolve_rooted(from, true)?;
        let (nt, _) = self.resolve_rooted(to, true)?;
        self.rename(&nf, &nt)
    }

    fn sync_dir(&mut self, path: &str) -> IoResult<()> {
        let (norm, _) = self.resolve_rooted(path, false)?;
        self.take_fault(&norm)?;
        if !self.dir_exists(&norm) {
            return Err(IoError::new(
                IoErrorKind::NotFound,
                format!("missing dir {norm}"),
            ));
        }
        if self.pending_dirs.remove(&norm) {
            self.committed_dirs.insert(norm.clone());
        }
        let prefix = if norm == "/" {
            "/".to_owned()
        } else {
            format!("{norm}/")
        };
        let removed: Vec<String> = self
            .pending_removed
            .iter()
            .filter(|p| p.starts_with(&prefix) && !p[prefix.len()..].contains('/'))
            .cloned()
            .collect();
        for p in removed {
            self.pending_removed.remove(&p);
            self.committed_files.remove(&p);
            self.committed_dirs.remove(&p);
        }
        Ok(())
    }

    fn remove_rooted(&mut self, path: &str) -> IoResult<()> {
        let (norm, _) = self.resolve_rooted(path, true)?;
        self.remove(&norm)
    }

    fn mkdir_all_rooted(&mut self, path: &str) -> IoResult<()> {
        let (norm, _) = self.resolve_rooted(path, true)?;
        self.mkdir_all(&norm)
    }

    fn read_dir_rooted(&mut self, path: &str) -> IoResult<Vec<String>> {
        let (norm, _) = self.resolve_rooted(path, false)?;
        self.read_dir(&norm)
    }

    fn live_file_handles(&self) -> usize {
        self.handles.live_count()
    }
}

impl FsCap for MemFs {
    fn read(&mut self, path: &str) -> IoResult<Vec<u8>> {
        let (norm, _) = self.check_fs_cap_path(path, false)?;
        self.take_fault(&norm)?;
        self.lookup_file(&norm)
            .map(|f| f.data.clone())
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, format!("missing file {norm}")))
    }

    fn write(&mut self, path: &str, data: &[u8]) -> IoResult<()> {
        let (norm, max_bytes) = self.check_fs_cap_path(path, true)?;
        if max_bytes > 0 && data.len() > max_bytes {
            return Err(IoError::new(
                IoErrorKind::LimitExceeded,
                "write exceeds Fs grant max_file_bytes",
            ));
        }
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
        let (norm, max_bytes) = self.check_fs_cap_path(path, true)?;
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
        if max_bytes > 0 && buf.len() > max_bytes {
            return Err(IoError::new(
                IoErrorKind::LimitExceeded,
                "append exceeds Fs grant max_file_bytes",
            ));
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
                data: buf,
                inode,
                mtime_ns,
            },
        );
        Ok(())
    }

    fn rename(&mut self, from: &str, to: &str) -> IoResult<()> {
        let (nf, _) = self.check_fs_cap_path(from, true)?;
        let (nt, _) = self.check_fs_cap_path(to, true)?;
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
        let (norm, _) = self.check_fs_cap_path(path, true)?;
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
        let (norm, _) = self.check_fs_cap_path(path, true)?;
        self.take_fault(&norm)?;
        let mut acc = String::new();
        for seg in norm.split('/').filter(|s| !s.is_empty()) {
            acc.push('/');
            acc.push_str(seg);
            if self.lookup_file(&acc).is_some() {
                return Err(IoError::new(IoErrorKind::AlreadyExists, "expected a directory"));
            }
            self.pending_removed.remove(&acc);
            if !self.committed_dirs.contains(&acc) {
                self.pending_dirs.insert(acc.clone());
            }
        }
        Ok(())
    }

    fn read_dir(&mut self, path: &str) -> IoResult<Vec<String>> {
        let (norm, _) = self.check_fs_cap_path(path, false)?;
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
        let (norm, _) = self.check_fs_cap_path(path, false)?;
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
    peer_eof: bool,
    write_closed: bool,
    rst: bool,
}

#[derive(Clone, Debug)]
struct LoopbackListener {
    addr: SocketAddr,
    std_addr: std::net::SocketAddr,
    backlog: VecDeque<(StreamId, SocketAddr)>,
}

#[derive(Clone, Debug)]
struct LoopbackUdp {
    addr: SocketAddr,
    inbox: VecDeque<(Vec<u8>, SocketAddr)>,
}

/// Deterministic zero-syscall multi-endpoint TCP/UDP/DNS loopback switch
/// with partition, packet-drop, backpressure, half-close, RST, and grant hooks.
#[derive(Debug)]
pub struct LoopbackNet {
    grant: NetGrant,
    listeners: BTreeMap<ListenerId, LoopbackListener>,
    listener_by_addr: BTreeMap<std::net::SocketAddr, ListenerId>,
    streams: BTreeMap<StreamId, LoopbackStream>,
    udp_sockets: BTreeMap<UdpId, LoopbackUdp>,
    udp_by_addr: BTreeMap<SocketAddr, UdpId>,
    dns: BTreeMap<String, Vec<IpAddr>>,
    partitions: BTreeSet<([u8; 4], [u8; 4])>,
    listener_handles: HandleTable<ListenerId>,
    stream_handles: HandleTable<StreamId>,
    rx_cap: usize,
    drop_next_udp_count: usize,
    next_id: u64,
    next_ephemeral_port: u16,
}

impl Default for LoopbackNet {
    /// Denies all ambient network access by default.
    fn default() -> Self {
        Self::denied()
    }
}

impl LoopbackNet {
    /// Creates an empty loopback switch with `"localhost"` mapped to `127.0.0.1`
    /// and a default loopback grant of `256` concurrent streams (with DNS enabled
    /// for v0.0.6 compatibility; use [`Self::default`] or [`Self::denied`] for
    /// deny-by-default sandboxing).
    pub fn new() -> Self {
        Self::with_grant(NetGrant::loopback_with_dns(256))
    }

    /// Creates a loopback switch denying all network operations by default.
    pub fn denied() -> Self {
        Self::with_grant(NetGrant::denied())
    }

    /// Creates a loopback switch enforcing `grant`.
    pub fn with_grant(grant: NetGrant) -> Self {
        let max_conns = grant.max_connections.max(1);
        let mut dns = BTreeMap::new();
        dns.insert(
            "localhost".to_owned(),
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        );
        Self {
            grant,
            listeners: BTreeMap::new(),
            listener_by_addr: BTreeMap::new(),
            streams: BTreeMap::new(),
            udp_sockets: BTreeMap::new(),
            udp_by_addr: BTreeMap::new(),
            dns,
            partitions: BTreeSet::new(),
            listener_handles: HandleTable::new(max_conns),
            stream_handles: HandleTable::new(max_conns),
            rx_cap: 64 * 1024,
            drop_next_udp_count: 0,
            next_id: 1,
            next_ephemeral_port: 49_152,
        }
    }

    /// Sets per-stream receive buffer capacity to test backpressure and short writes.
    pub fn set_rx_cap(&mut self, cap: usize) {
        self.rx_cap = cap.max(1);
    }

    /// Abruptly resets `stream`, forcing `ConnectionReset` (TCP RST) on the peer.
    pub fn reset_stream(&mut self, stream: StreamHandle) -> IoResult<()> {
        let sid = self.stream_handles.remove(stream.0)?;
        if let Some(s) = self.streams.remove(&sid) {
            if let Some(pid) = s.peer {
                if let Some(p) = self.streams.get_mut(&pid) {
                    p.rst = true;
                    p.peer_eof = true;
                    p.peer = None;
                }
            }
        }
        Ok(())
    }

    /// Adds a deterministic IPv4 DNS record.
    pub fn add_dns_record(&mut self, host: &str, ip: [u8; 4]) {
        self.add_dns_ip(host, IpAddr::V4(Ipv4Addr::from(ip)));
    }

    /// Adds a deterministic IPv4 or IPv6 DNS record.
    pub fn add_dns_ip(&mut self, host: &str, ip: IpAddr) {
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

    fn resolve_std_port(&mut self, addr: std::net::SocketAddr) -> std::net::SocketAddr {
        if addr.port() != 0 {
            return addr;
        }
        let port = self.next_ephemeral_port;
        self.next_ephemeral_port = self.next_ephemeral_port.wrapping_add(1).max(49_152);
        std::net::SocketAddr::new(addr.ip(), port)
    }

    fn legacy_of(addr: std::net::SocketAddr) -> SocketAddr {
        match addr {
            std::net::SocketAddr::V4(v4) => SocketAddr::new(v4.ip().octets(), v4.port()),
            std::net::SocketAddr::V6(v6) => {
                let ip = v6.ip().to_ipv4_mapped().map_or([0; 4], |v4| v4.octets());
                SocketAddr::new(ip, v6.port())
            }
        }
    }

    fn to_std_v4(addr: SocketAddr) -> std::net::SocketAddr {
        std::net::SocketAddr::new(IpAddr::V4(Ipv4Addr::from(addr.ip)), addr.port)
    }

    fn connect_std_raw(&mut self, target: std::net::SocketAddr) -> IoResult<StreamHandle> {
        if self.stream_handles.live_count() >= self.grant.max_connections {
            return Err(IoError::new(
                IoErrorKind::LimitExceeded,
                format!("connection limit {} reached", self.grant.max_connections),
            ));
        }
        let client_addr = self.resolve_port(SocketAddr::new([127, 0, 0, 1], 0));
        let legacy_target = Self::legacy_of(target);
        if self.is_partitioned(client_addr.ip, legacy_target.ip) {
            return Err(IoError::new(
                IoErrorKind::ConnectionRefused,
                "network partitioned",
            ));
        }
        let &lid = self
            .listener_by_addr
            .get(&target)
            .ok_or_else(|| IoError::new(IoErrorKind::ConnectionRefused, "no listener"))?;
        let cid = StreamId(self.alloc_id());
        let sid = StreamId(self.alloc_id());
        self.streams.insert(
            cid,
            LoopbackStream {
                local: client_addr,
                peer: Some(sid),
                rx: VecDeque::new(),
                peer_eof: false,
                write_closed: false,
                rst: false,
            },
        );
        self.streams.insert(
            sid,
            LoopbackStream {
                local: legacy_target,
                peer: Some(cid),
                rx: VecDeque::new(),
                peer_eof: false,
                write_closed: false,
                rst: false,
            },
        );
        if let Some(l) = self.listeners.get_mut(&lid) {
            l.backlog.push_back((sid, client_addr));
        }
        match self.stream_handles.insert(cid) {
            Ok(id) => Ok(StreamHandle(id)),
            Err(e) => {
                self.close_raw_stream(cid);
                Err(e)
            }
        }
    }

    /// Connects via the deterministic DNS map, returning any resolved IPs for recording.
    pub fn connect_tcp_host_recorded(
        &mut self,
        host: &str,
        port: u16,
    ) -> (IoResult<StreamHandle>, Option<Vec<IpAddr>>) {
        if port == 0 || host.is_empty() || host.bytes().any(|b| b == 0) {
            return (
                Err(IoError::new(
                    IoErrorKind::InvalidInput,
                    "invalid host or port",
                )),
                None,
            );
        }
        if let Some(ip) = parse_host_ip_literal(host) {
            let target = std::net::SocketAddr::new(ip, port);
            if let Err(e) = self.grant.check_connect_std(target) {
                return (Err(e), None);
            }
            return (self.connect_std_raw(target), None);
        }
        let normalized = match normalize_hostname(host) {
            Ok(h) => h,
            Err(e) => return (Err(e), None),
        };
        if let Err(e) = self.grant.check_connect_host(&normalized, port) {
            return (Err(e), None);
        }
        let Some(ips) = self.dns.get(&normalized).cloned() else {
            return (
                Err(IoError::new(
                    IoErrorKind::NotFound,
                    format!("unknown host {normalized}"),
                )),
                None,
            );
        };
        if let Some(bad) = ips.iter().copied().find(|&ip| is_forbidden_resolved_ip(ip)) {
            return (
                Err(IoError::new(
                    IoErrorKind::PermissionDenied,
                    format!("DNS resolution for {normalized} returned forbidden address {bad}"),
                )),
                Some(ips),
            );
        }
        let mut last_err = IoError::new(IoErrorKind::NotFound, "no resolved addresses");
        for &ip in &ips {
            match self.connect_std_raw(std::net::SocketAddr::new(ip, port)) {
                Ok(h) => return (Ok(h), Some(ips)),
                Err(e) => last_err = e,
            }
        }
        (Err(last_err), Some(ips))
    }

    /// Resolves a granted hostname or loopback IPv4 literal via the deterministic DNS map.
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
        let ips = self
            .dns
            .get(&norm)
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, format!("unknown host {norm}")))?;
        for &ip in ips {
            if let IpAddr::V4(v4) = ip {
                if !is_forbidden_resolved_ip(ip) {
                    return Ok(SocketAddr::new(v4.octets(), 0));
                }
            }
        }
        Err(IoError::new(IoErrorKind::NotFound, format!("no allowed IPv4 address for {norm}")))
    }

    fn close_raw_stream(&mut self, stream: StreamId) {
        if let Some(s) = self.streams.remove(&stream) {
            if let Some(pid) = s.peer {
                if let Some(p) = self.streams.get_mut(&pid) {
                    p.peer_eof = true;
                    p.peer = None;
                }
            }
        }
    }
}

impl NetCap for LoopbackNet {
    fn tcp_listen(&mut self, addr: SocketAddr) -> IoResult<ListenerId> {
        let bound = self.resolve_port(addr);
        let std_bound = Self::to_std_v4(bound);
        if self.listener_by_addr.contains_key(&std_bound) {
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
                std_addr: std_bound,
                backlog: VecDeque::new(),
            },
        );
        self.listener_by_addr.insert(std_bound, id);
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
        let std_addr = Self::to_std_v4(addr);
        let &lid = self
            .listener_by_addr
            .get(&std_addr)
            .ok_or_else(|| IoError::new(IoErrorKind::ConnectionRefused, "no listener"))?;
        let cid = StreamId(self.alloc_id());
        let sid = StreamId(self.alloc_id());
        self.streams.insert(
            cid,
            LoopbackStream {
                local: client_addr,
                peer: Some(sid),
                rx: VecDeque::new(),
                peer_eof: false,
                write_closed: false,
                rst: false,
            },
        );
        self.streams.insert(
            sid,
            LoopbackStream {
                local: addr,
                peer: Some(cid),
                rx: VecDeque::new(),
                peer_eof: false,
                write_closed: false,
                rst: false,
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
        if s.rst {
            return Err(IoError::new(
                IoErrorKind::ConnectionReset,
                "connection reset by peer",
            ));
        }
        if s.rx.is_empty() {
            if s.peer_eof {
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
            if s.rst {
                return Err(IoError::new(
                    IoErrorKind::ConnectionReset,
                    "connection reset by peer",
                ));
            }
            if s.write_closed {
                return Err(IoError::new(IoErrorKind::Closed, "write half closed"));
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
        let rx_cap = self.rx_cap;
        let peer = self
            .streams
            .get_mut(&pid)
            .ok_or_else(|| IoError::new(IoErrorKind::ConnectionReset, "peer gone"))?;
        if peer.rst {
            return Err(IoError::new(
                IoErrorKind::ConnectionReset,
                "peer reset connection",
            ));
        }
        let avail = rx_cap.saturating_sub(peer.rx.len());
        if avail == 0 {
            return Err(IoError::new(
                IoErrorKind::WouldBlock,
                "peer receive buffer full (backpressure)",
            ));
        }
        let n = buf.len().min(avail);
        peer.rx.extend(buf[..n].iter().copied());
        Ok(n)
    }

    fn tcp_close(&mut self, stream: StreamId) {
        self.close_raw_stream(stream);
    }

    fn listener_close(&mut self, listener: ListenerId) {
        if let Some(l) = self.listeners.remove(&listener) {
            self.listener_by_addr.remove(&l.std_addr);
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
        let ips = self
            .dns
            .get(&host.to_ascii_lowercase())
            .ok_or_else(|| IoError::new(IoErrorKind::NotFound, format!("unknown host {host}")))?;
        let out: Vec<[u8; 4]> = ips
            .iter()
            .filter_map(|ip| match ip {
                IpAddr::V4(v4) => Some(v4.octets()),
                IpAddr::V6(_) => None,
            })
            .collect();
        if out.is_empty() {
            return Err(IoError::new(
                IoErrorKind::NotFound,
                format!("no IPv4 record for {host}"),
            ));
        }
        Ok(out)
    }
}

impl NetHandleCap for LoopbackNet {
    fn bind_tcp(&mut self, addr: SocketAddr) -> IoResult<ListenerHandle> {
        self.grant.check_bind(addr)?;
        let lid = self.tcp_listen(addr)?;
        match self.listener_handles.insert(lid) {
            Ok(id) => Ok(ListenerHandle(id)),
            Err(e) => {
                self.listener_close(lid);
                Err(e)
            }
        }
    }

    fn bind_tcp_addr(&mut self, addr: &str) -> IoResult<ListenerHandle> {
        let parsed = parse_ip_port(addr)?;
        self.grant.check_listen_std(parsed)?;
        let bound = self.resolve_std_port(parsed);
        if self.listener_by_addr.contains_key(&bound) {
            return Err(IoError::new(
                IoErrorKind::AlreadyExists,
                format!("address already bound: {bound}"),
            ));
        }
        let lid = ListenerId(self.alloc_id());
        self.listeners.insert(
            lid,
            LoopbackListener {
                addr: Self::legacy_of(bound),
                std_addr: bound,
                backlog: VecDeque::new(),
            },
        );
        self.listener_by_addr.insert(bound, lid);
        match self.listener_handles.insert(lid) {
            Ok(id) => Ok(ListenerHandle(id)),
            Err(e) => {
                self.listener_close(lid);
                Err(e)
            }
        }
    }

    fn listener_local_addr(&self, listener: ListenerHandle) -> IoResult<SocketAddr> {
        let lid = *self.listener_handles.get(listener.0)?;
        self.tcp_local_addr(lid)
    }

    fn stream_peer_addr(&self, stream: StreamHandle) -> IoResult<SocketAddr> {
        let sid = *self.stream_handles.get(stream.0)?;
        let s = self
            .streams
            .get(&sid)
            .ok_or_else(|| IoError::new(IoErrorKind::StaleHandle, "unknown stream"))?;
        let pid = s
            .peer
            .ok_or_else(|| IoError::new(IoErrorKind::Closed, "peer closed"))?;
        self.streams
            .get(&pid)
            .map(|p| p.local)
            .ok_or_else(|| IoError::new(IoErrorKind::Closed, "peer closed"))
    }

    fn accept_tcp(&mut self, listener: ListenerHandle) -> IoResult<(StreamHandle, SocketAddr)> {
        if self.stream_handles.live_count() >= self.grant.max_connections {
            return Err(IoError::new(
                IoErrorKind::LimitExceeded,
                format!("connection limit {} reached", self.grant.max_connections),
            ));
        }
        let lid = *self.listener_handles.get(listener.0)?;
        let (sid, peer) = self.tcp_accept(lid)?;
        match self.stream_handles.insert(sid) {
            Ok(id) => Ok((StreamHandle(id), peer)),
            Err(e) => {
                self.close_raw_stream(sid);
                Err(e)
            }
        }
    }

    fn connect_tcp(&mut self, addr: SocketAddr) -> IoResult<StreamHandle> {
        self.grant.check_connect(addr)?;
        if self.stream_handles.live_count() >= self.grant.max_connections {
            return Err(IoError::new(
                IoErrorKind::LimitExceeded,
                format!("connection limit {} reached", self.grant.max_connections),
            ));
        }
        let sid = self.tcp_connect(addr)?;
        match self.stream_handles.insert(sid) {
            Ok(id) => Ok(StreamHandle(id)),
            Err(e) => {
                self.close_raw_stream(sid);
                Err(e)
            }
        }
    }

    fn connect_tcp_host(
        &mut self,
        host: &str,
        port: u16,
        _deadline: Deadline,
        _clock: &mut impl ClockCap,
    ) -> IoResult<StreamHandle> {
        self.connect_tcp_host_recorded(host, port).0
    }

    fn read_stream(&mut self, stream: StreamHandle, buf: &mut [u8]) -> IoResult<usize> {
        let sid = *self.stream_handles.get(stream.0)?;
        self.tcp_read(sid, buf)
    }

    fn write_stream(&mut self, stream: StreamHandle, buf: &[u8]) -> IoResult<usize> {
        let sid = *self.stream_handles.get(stream.0)?;
        self.tcp_write(sid, buf)
    }

    fn poll_ready(
        &mut self,
        stream: StreamHandle,
        interest: u32,
        deadline: Deadline,
        clock: &mut impl ClockCap,
        cancel: &CancelToken,
    ) -> IoResult<u32> {
        cancel.check()?;
        let sid = *self.stream_handles.get(stream.0)?;
        let s = self
            .streams
            .get(&sid)
            .ok_or_else(|| IoError::new(IoErrorKind::StaleHandle, "unknown stream"))?;
        let mut flags = 0u32;
        if s.rst && (interest & (crate::ready::ERROR | crate::ready::HUP | crate::ready::READ)) != 0
        {
            flags |= crate::ready::ERROR | crate::ready::HUP;
        }
        if (interest & crate::ready::READ) != 0 && !s.rx.is_empty() {
            flags |= crate::ready::READ;
        }
        if (interest & (crate::ready::HUP | crate::ready::READ)) != 0 && s.rx.is_empty() && s.peer_eof
        {
            flags |= crate::ready::READ | crate::ready::HUP;
        }
        if (interest & crate::ready::WRITE) != 0 && !s.write_closed && !s.rst {
            if let Some(pid) = s.peer {
                if let Some(p) = self.streams.get(&pid) {
                    if p.rx.len() < self.rx_cap {
                        flags |= crate::ready::WRITE;
                    }
                }
            }
        }
        if flags != 0 {
            return Ok(flags);
        }
        deadline.check(clock)?;
        Err(IoError::new(
            IoErrorKind::WouldBlock,
            "no readiness event pending",
        ))
    }

    fn shutdown_write(&mut self, stream: StreamHandle) -> IoResult<()> {
        let sid = *self.stream_handles.get(stream.0)?;
        let peer_id = {
            let s = self
                .streams
                .get_mut(&sid)
                .ok_or_else(|| IoError::new(IoErrorKind::StaleHandle, "unknown stream"))?;
            s.write_closed = true;
            s.peer
        };
        if let Some(pid) = peer_id {
            if let Some(p) = self.streams.get_mut(&pid) {
                p.peer_eof = true;
            }
        }
        Ok(())
    }

    fn close_stream(&mut self, stream: StreamHandle) -> IoResult<()> {
        let sid = self.stream_handles.remove(stream.0)?;
        self.close_raw_stream(sid);
        Ok(())
    }

    fn close_listener(&mut self, listener: ListenerHandle) -> IoResult<()> {
        let lid = self.listener_handles.remove(listener.0)?;
        self.listener_close(lid);
        Ok(())
    }

    fn live_net_handles(&self) -> (usize, usize) {
        (
            self.listener_handles.live_count(),
            self.stream_handles.live_count(),
        )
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

    /// Sets the wall-clock Unix epoch independently of monotonic `now_ns()`
    /// (to prove NTP/wall-clock jumps cannot break monotonic deadlines).
    pub fn set_wall_epoch_ms(&mut self, epoch_ms: u64) {
        self.unix_epoch_ms = epoch_ms;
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
