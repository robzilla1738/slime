//! Shared input reconciliation for check, test and live-reload sessions.
#[cfg(not(target_os = "macos"))]
use notify::{EventKind, RecursiveMode, Watcher};
use slime_diagnostics::FileId;
use slime_pkg::{CompiledPackage, Edition, Manifest};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(not(target_os = "macos"))]
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub(crate) type Snapshot = BTreeMap<PathBuf, Option<blake3::Hash>>;
pub(crate) const SETTLE_TIME: Duration = Duration::from_millis(1);
const TRUNCATE_SETTLE_TIME: Duration = Duration::from_millis(12);
const GRAPH_SETTLE_TIME: Duration = Duration::from_millis(50);

#[derive(Default)]
pub(crate) struct Inputs {
    pub(crate) files: Snapshot,
    pub(crate) source_workers: usize,
    #[cfg(target_os = "macos")]
    directories: macos::Directories,
    #[cfg(target_os = "macos")]
    vnode_readers: macos::VnodeReaders,
    #[cfg(unix)]
    handles: BTreeMap<PathBuf, std::sync::Mutex<Arc<SourceHandle>>>,
    assets: BTreeMap<PathBuf, slime_check::EmbedRequest>,
    // Only paths whose changes affect exactly one source unit can be patched.
    pub(crate) patchable: BTreeMap<PathBuf, (FileId, Edition)>,
    pub(crate) roots: BTreeMap<String, PathBuf>,
    // The outermost package whose digest includes each source. A nested
    // package may still see the same bytes after its parent loses the file.
    members: BTreeMap<PathBuf, Arc<Path>>,
    aliases: Vec<(PathBuf, Arc<Path>)>,
    pub(crate) locked: bool,
    // Bound resident syntax storage to the most recently edited source.
    pub(crate) syntax: Option<crate::test_watch::LeafSyntax>,
}

#[cfg(unix)]
struct SourceHandle {
    file: fs::File,
    identity: (u64, u64),
}

#[cfg(unix)]
impl SourceHandle {
    fn renew(slot: &mut Arc<Self>, path: &Path, current: (u64, u64)) -> Option<Arc<Self>> {
        if slot.identity != current {
            let replacement = Self::open(path)?;
            if replacement.identity != current {
                return None;
            }
            *slot = Arc::new(replacement);
        }
        Some(Arc::clone(slot))
    }

    fn open(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let (file, meta) = open_source(path).ok()?;
        Some(Self {
            file,
            identity: (meta.dev(), meta.ino()),
        })
    }
}

// Each scan owns its offset, including when two clients inspect one handle.
#[cfg(unix)]
struct SourceReader<'a> {
    file: &'a fs::File,
    offset: u64,
}

#[cfg(unix)]
impl std::io::Read for SourceReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        use std::os::unix::fs::FileExt;
        let count = self.file.read_at(buffer, self.offset)?;
        self.offset += count as u64;
        Ok(count)
    }
}

fn open_source(path: &Path) -> std::io::Result<(fs::File, fs::Metadata)> {
    // A path can become a pipe between notification and open. Do not
    // wait for a writer just to discover it is no longer a source.
    #[cfg(unix)]
    let file = {
        use rustix::fs::{open, Mode, OFlags};
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
        fs::File::from(open(path, flags, Mode::empty())?)
    };
    #[cfg(not(unix))]
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::other("expected a regular file"));
    }
    Ok((file, meta))
}

// Single-file recompilation must use the same nonblocking open as the
// wakeup path. The initial and recovery snapshots check the bytes again.
pub(crate) fn read_watched_text(file: &str) -> Result<String, String> {
    open_source(Path::new(file))
        .and_then(|(source, _)| std::io::read_to_string(source))
        .map_err(|e| format!("failed to read `{file}`: {e}"))
}

// Files beyond the resident reader budget and resolved assets must also
// reject a descriptor that lost its path during a slow open or read.
fn read_current<T>(path: &Path, read: impl FnOnce(&fs::File, u64) -> Option<T>) -> Option<T> {
    let (file, meta) = open_source(path).ok()?;
    let result = read(&file, meta.len())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if identity(path) != Some((meta.dev(), meta.ino())) {
            return None;
        }
    }
    Some(result)
}

fn read_source(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    read_current(path, |mut file, len| {
        let mut bytes = Vec::with_capacity(len.min(4 * 1024 * 1024) as usize);
        file.read_to_end(&mut bytes).ok()?;
        Some(bytes)
    })
}

fn digest(path: &Path) -> Option<blake3::Hash> {
    read_current(path, |file, _| hash_reader(file))
}

fn hash_reader(reader: impl std::io::Read) -> Option<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    hash.update_reader(reader).ok()?;
    Some(hash.finalize())
}

impl Inputs {
    fn track(&mut self, path: PathBuf) {
        self.files.insert(path.clone(), digest(&path));
    }

    pub(crate) fn track_requests(&mut self, check: Option<&slime_check::CheckResult>) {
        let Some(check) = check else { return };
        for request in &check.embed_requests {
            if let Some(path) = request.logical_path() {
                self.patchable.remove(&path);
                self.files
                    .entry(path.clone())
                    .or_insert_with(|| request.resolve().ok().and_then(|p| digest(&p)));
                self.assets.insert(path, request.clone());
            }
        }
    }

    fn add_assets(&mut self, mir: &slime_mir::Module) -> Result<(), String> {
        if mir.embedded_assets.is_empty() {
            return Ok(());
        }
        for (_, path, bytes) in mir.asset_inputs() {
            // A source file can itself supply static bytes to any function.
            // Keep its digest in the snapshot, but require lowering every
            // consumer again even when the source edit is only a comment.
            self.patchable.remove(path);
            let hash = Some(blake3::hash(bytes));
            if self
                .files
                .insert(path.to_owned(), hash)
                .is_some_and(|previous| previous != hash)
            {
                return Err(format!("asset changed while compiling {}", path.display()));
            }
        }
        Ok(())
    }

    fn record_member(&mut self, root: &Arc<Path>, path: &Path) {
        self.members
            .entry(path.to_owned())
            .and_modify(|owner| {
                if owner.starts_with(root.as_ref()) {
                    *owner = root.clone();
                }
            })
            .or_insert_with(|| root.clone());
    }

    pub fn package(pkg: &CompiledPackage, locked: bool) -> Result<Self, String> {
        let mut inputs = Self {
            locked: locked || pkg.gpu.is_some(),
            ..Default::default()
        };
        for (name, p) in &pkg.graph.packages {
            inputs.roots.insert(name.clone(), p.root.clone());
            inputs.files.insert(
                p.root.join("slime.toml"),
                Some(blake3::hash(p.manifest_source.as_bytes())),
            );
            let root: Arc<Path> = Arc::from(p.root.as_path());
            for path in &p.resolution_aliases {
                inputs.aliases.push((path.clone(), root.clone()));
            }
            for (path, text) in p.source_snapshot() {
                inputs.record_member(&root, path);
                let hash = Some(blake3::hash(text.as_bytes()));
                if inputs
                    .files
                    .insert(path.to_owned(), hash)
                    .is_some_and(|old| old != hash)
                {
                    return Err(format!("source changed while compiling {}", path.display()));
                }
            }
            if locked {
                inputs.track(p.root.join("slime.lock"));
            }
        }
        for src in pkg.sources.files() {
            let Some(root) = pkg.hir.source_roots.get(&src.id()) else {
                continue;
            };
            let (_, name) = src.name().split_once('/').ok_or("missing source path")?;
            let path = root.join(name);
            inputs
                .patchable
                .insert(path, (src.id(), pkg.hir.source_editions[&src.id()]));
        }
        // Small workspaces rarely recover thread startup costs. Bound the
        // number of simultaneous reads, including the caller, on large ones.
        let bytes: usize = pkg.sources.files().map(|src| src.source().len()).sum();
        if bytes >= 1024 * 1024 && inputs.patchable.len() >= 8 {
            inputs.source_workers =
                std::thread::available_parallelism().map_or(1, |cpus| cpus.get().min(4));
        }
        inputs.add_assets(&pkg.mir)?;
        inputs.track_requests(Some(&pkg.check));
        #[cfg(unix)]
        inputs.open_sources();
        Ok(inputs)
    }

    pub fn single(
        file: &str,
        text: &str,
        edition: Edition,
        mir: Option<&slime_mir::Module>,
    ) -> Result<Self, String> {
        let mut inputs = Self::default();
        let path = std::path::absolute(file).map_err(|e| e.to_string())?;
        for parent in path.ancestors().skip(1) {
            let manifest = parent.join("slime.toml");
            inputs.track(manifest.clone());
            if manifest.is_file() {
                break;
            }
        }
        if Manifest::source_edition(&path)? != edition {
            return Err("edition changed while compiling".into());
        }
        inputs.patchable.insert(path.clone(), (FileId(0), edition));
        inputs
            .files
            .insert(path, Some(blake3::hash(text.as_bytes())));
        if let Some(mir) = mir {
            inputs.add_assets(mir)?;
        }
        // Single-file checks share the same descriptor and inode validation
        // as package checks, including after atomic saves.
        #[cfg(unix)]
        inputs.open_sources();
        Ok(inputs)
    }

    // Avoid reopening every source on each reconciliation. Bounded to
    // leave descriptors for notifications and other commands. Replaced
    // files renew their slot on demand, even if a notification was lost.
    #[cfg(unix)]
    fn open_sources(&mut self) {
        // Include manifests and lockfiles. Reopening them on every scan
        // can cost more than reading the source on a large package graph.
        let limit = 96;
        #[cfg(target_os = "macos")]
        let limit = limit.min(macos::file_budget());
        for path in self
            .files
            .keys()
            .filter(|p| !self.assets.contains_key(*p))
            .take(limit)
        {
            if let Some(handle) = SourceHandle::open(path) {
                self.handles
                    .insert(path.clone(), std::sync::Mutex::new(Arc::new(handle)));
            }
        }
    }

    #[cfg(unix)]
    fn resident(&self, path: &Path) -> Option<(Arc<SourceHandle>, u64)> {
        use std::os::unix::fs::MetadataExt;
        let Some(slot) = self.handles.get(path) else {
            #[cfg(target_os = "macos")]
            if let Some(handle) = self.vnode_readers.get(path) {
                let meta = fs::metadata(path).ok()?;
                return (handle.identity == (meta.dev(), meta.ino())).then_some((handle, meta.len()));
            }
            return None;
        };
        let mut handle = slot.lock().ok()?;
        let meta = fs::metadata(path).ok()?;
        let current = (meta.dev(), meta.ino());
        // Release the slot before positional I/O. Readers verify the path
        // again after reading, even when a newer scan has renewed this slot.
        Some((SourceHandle::renew(&mut handle, path, current)?, meta.len()))
    }

    pub(crate) fn read(&self, path: &Path) -> Option<Vec<u8>> {
        if let Some(request) = self.assets.get(path) {
            return read_source(&request.resolve().ok()?);
        }
        #[cfg(unix)]
        if let Some((handle, len)) = self.resident(path) {
            use std::io::Read;
            let mut bytes = Vec::with_capacity(len.min(4 * 1024 * 1024) as usize);
            let mut reader = SourceReader {
                file: &handle.file,
                offset: 0,
            };
            reader.read_to_end(&mut bytes).ok()?;
            if identity(path) == Some(handle.identity) {
                return Some(bytes);
            }
        }
        read_source(path)
    }

    // Lock digests must describe the program under test. Reuse the exact
    // bytes in its source map and check every digest against the revision.
    // Inputs with no resident text (e.g. unlinked files) are read normally.
    pub(crate) fn package_digest(
        &self,
        root: &Path,
        sources: &slime_diagnostics::SourceMap,
    ) -> Option<String> {
        use std::borrow::Cow;
        let read = |path: &Path| {
            let bytes = match self.patchable.get(path) {
                Some((id, _)) => Cow::Borrowed(sources.get(*id)?.source().as_bytes()),
                None => Cow::Owned(self.read(path)?),
            };
            (self.files.get(path)? == &Some(blake3::hash(&bytes))).then_some(bytes)
        };
        let manifest = read(&root.join("slime.toml"))?;
        slime_pkg::hash_package_sources(root, Some(&manifest), |path| {
            read(path).ok_or_else(|| format!("source changed: {}", path.display()))
        })
        .ok()
    }

    fn fingerprint(&self, path: &Path) -> Option<blake3::Hash> {
        if let Some(request) = self.assets.get(path) {
            return digest(&request.resolve().ok()?);
        }
        #[cfg(unix)]
        if let Some((handle, _)) = self.resident(path) {
            let hash = hash_reader(SourceReader {
                file: &handle.file,
                offset: 0,
            })?;
            if identity(path) == Some(handle.identity) {
                return Some(hash);
            }
        }
        digest(path)
    }

    fn tracked_files(&self) -> Snapshot {
        if self.source_workers < 2 || self.patchable.len() < 2 {
            return self
                .files
                .keys()
                .map(|p| (p.clone(), self.fingerprint(p)))
                .collect();
        }
        // Finish all workers before checking membership. Resolve and
        // read embedded assets separately from the source scan.
        let (sources, other): (Vec<_>, Vec<_>) = self
            .files
            .keys()
            .partition(|p| !self.assets.contains_key(*p));
        let mut files = Snapshot::new();
        let width = sources.len().div_ceil(self.source_workers).max(1);
        std::thread::scope(|scope| {
            let hash = |paths: &[&PathBuf]| -> Snapshot {
                paths
                    .iter()
                    .map(|p| ((*p).clone(), self.fingerprint(p)))
                    .collect()
            };
            let mut groups = sources.chunks(width);
            let local = groups.next().unwrap_or_default();
            let mut jobs = Vec::new();
            for paths in groups {
                match std::thread::Builder::new().spawn_scoped(scope, move || hash(paths)) {
                    Ok(job) => jobs.push(job),
                    Err(_) => files.extend(hash(paths)),
                }
            }
            files.extend(hash(local));
            for job in jobs {
                files.extend(job.join().expect("watch source digest worker"));
            }
        });
        files.extend(other.into_iter().map(|p| (p.clone(), self.fingerprint(p))));
        files
    }

    fn settle_time(&self, files: &Snapshot) -> Duration {
        // The manifest and its new entry are published by separate renames.
        // Either can arrive first. Confirm the entire graph after a quiet
        // interval even if a move left the number of paths unchanged.
        if files.len() != self.files.len() {
            return GRAPH_SETTLE_TIME;
        }
        let empty = Some(blake3::hash(b""));
        let mut interval = SETTLE_TIME;
        for ((path, hash), (previous, old)) in files.iter().zip(&self.files) {
            if path != previous {
                return GRAPH_SETTLE_TIME;
            }
            if hash == old {
                continue;
            }
            if hash.is_none() || path.ends_with("slime.toml") {
                return GRAPH_SETTLE_TIME;
            }
            // In-place saves can briefly expose an empty source. A persistent
            // truncation must still reach the compiler.
            if *hash == empty && self.patchable.contains_key(path) {
                interval = TRUNCATE_SETTLE_TIME;
            }
        }
        interval
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        let mut files = self.tracked_files();
        let mut remaining: HashMap<&Path, &Path> = self
            .members
            .iter()
            .map(|(path, root)| (path.as_path(), root.as_ref()))
            .collect();
        #[cfg(target_os = "macos")]
        let list = |path: &Path| self.directories.read(path, self.files.len());
        #[cfg(not(target_os = "macos"))]
        let list = |_: &Path| None;
        slime_pkg::ResolvedPackage::visit_source_roots_with(
            self.roots.values().map(PathBuf::as_path),
            list,
            |root, result| match result {
                // Descendant directories were reached without following
                // symlinks. Only the starting directory needs resolution.
                Ok(paths) if fs::canonicalize(root).is_ok_and(|path| path == root) => {
                    for path in paths {
                        match remaining.remove(path.as_path()) {
                            Some(owner) if owner == root => {}
                            None if !files.contains_key(&path) => {
                                let hash = digest(&path);
                                files.insert(path, hash);
                            }
                            // A source changed owners or was already tracked
                            // as an asset. Content alone cannot signal this.
                            _ => {
                                files.remove(&root.join("slime.toml"));
                            }
                        }
                    }
                }
                _ => {
                    files.remove(&root.join("slime.toml"));
                }
            },
        );
        // An old path may still be readable through a directory symlink
        // even though the package walker no longer includes it.
        for path in remaining.keys() {
            files.remove(*path);
        }
        // Retargeting a dependency can leave every old input intact.
        for (alias, root) in &self.aliases {
            if !fs::canonicalize(alias).is_ok_and(|path| path == root.as_ref()) {
                files.remove(&root.join("slime.toml"));
            }
        }
        files
    }
}

pub(crate) fn revision(files: &Snapshot) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    for (path, bytes) in files {
        let key = path.as_os_str().as_encoded_bytes();
        hash.update(&(key.len() as u64).to_le_bytes());
        hash.update(key);
        hash.update(&[bytes.is_some() as u8]);
        if let Some(bytes) = bytes {
            hash.update(bytes.as_bytes());
        }
    }
    hash.finalize()
}

#[derive(Default)]
pub(crate) struct Refresh {
    pub elapsed: Duration,
    pub vnodes: Option<VnodeRefresh>,
}

#[derive(Default)]
pub(crate) struct VnodeRefresh {
    pub changed: usize,
    pub adopted: usize,
    pub identity: Duration,
    pub acquire: Duration,
    pub register: Duration,
}

// A check can prepare an in-memory patch during the quiet interval. It
// must still rearm the path and compare bytes before using that patch.
pub(crate) struct PendingCheck {
    path: PathBuf,
    hash: blake3::Hash,
    observed: Instant,
}

impl PendingCheck {
    fn from_hint(inputs: &Inputs, path: PathBuf) -> Option<Self> {
        if inputs.locked || !inputs.patchable.contains_key(&path) {
            return None;
        }
        let hash = inputs.fingerprint(&path)?;
        // A truncate followed by a write may span two notifications.
        // Let the complete-snapshot path settle an empty intermediate file.
        if hash == blake3::hash(b"") {
            return None;
        }
        (inputs.files.get(&path) != Some(&Some(hash))).then(|| Self {
            path,
            hash,
            observed: Instant::now(),
        })
    }

    pub(crate) fn confirm(self, watcher: &mut Notifications, inputs: &Inputs) -> bool {
        let mut observed = self.observed;
        let mut hash = Some(self.hash);
        loop {
            if let Some(remaining) = SETTLE_TIME.checked_sub(observed.elapsed()) {
                std::thread::sleep(remaining);
            }
            watcher.refresh(inputs);
            let next = inputs.fingerprint(&self.path);
            if next == hash {
                // A signature repair can consume a newer, complete caller
                // after waking on its truncated draft. Validate the bytes
                // the patch actually used, never the original notification.
                return next.is_some() && inputs.files.get(&self.path) == Some(&next);
            }
            // An atomic replacement can supersede the patch without another
            // wakeup. Demand two stable reads of the replacement as well.
            observed = Instant::now();
            hash = next;
        }
    }
}

pub(crate) struct Change {
    pub pending: Option<PendingCheck>,
    pub files: Snapshot,
    pub wakeup: &'static str,
    pub settle_ms: f64,
    // Subset of settle_ms spent rearming paths after the wakeup, before hashing.
    pub refresh: Refresh,
}

#[cfg(target_os = "macos")]
#[path = "watch_macos.rs"]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::Notifications;

const NOTIFICATION_POLL: Duration = Duration::from_millis(250);
#[cfg(target_os = "linux")]
const WRITE_CLOSE_WAIT: Duration = Duration::from_millis(75);
#[cfg(target_os = "linux")]
const EMPTY_CLOSE_WAIT: Duration = Duration::from_millis(1000);

// Linux reports IN_MODIFY for truncation and for each partial write.
// A close can arrive while the one-slot notification channel is full.
// Keep its state separately so a slow in-place save can finish before
// we choose between a leaf patch and recompiling the entire package.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct WriteState {
    active: std::collections::BTreeSet<PathBuf>,
    // Monotonic per-path close counter so an empty snapshot observed on a poll
    // before notify delivers IN_MODIFY still waits for the matching close.
    closed: BTreeMap<PathBuf, u64>,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct Writes {
    state: std::sync::Mutex<WriteState>,
    closed: std::sync::Condvar,
}

#[cfg(target_os = "linux")]
impl Writes {
    fn observe(&self, event: &notify::Event) {
        use notify::event::{AccessKind, AccessMode, ModifyKind};
        match event.kind {
            EventKind::Modify(ModifyKind::Data(_)) => {
                self.state
                    .lock()
                    .expect("write paths")
                    .active
                    .extend(event.paths.iter().cloned());
            }
            EventKind::Access(AccessKind::Close(AccessMode::Write))
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Name(_)) => {
                let mut state = self.state.lock().expect("write paths");
                for path in &event.paths {
                    state.active.remove(path);
                    let count = state.closed.entry(path.clone()).or_default();
                    *count = count.wrapping_add(1);
                }
                self.closed.notify_all();
            }
            _ => {}
        }
    }

    fn closed_snapshot(&self) -> BTreeMap<PathBuf, u64> {
        self.state.lock().expect("write paths").closed.clone()
    }

    fn settle(&self, timeout: Duration, affected: impl Fn(&Path) -> bool) {
        // Editors may retain a writable descriptor indefinitely. A lost
        // close or a writer that stays open must never block the next check.
        let state = self.state.lock().expect("write paths");
        let (mut state, _) = self
            .closed
            .wait_timeout_while(state, timeout, |s| {
                s.active.iter().any(|path| affected(path))
            })
            .expect("write close");
        state.active.retain(|path| !affected(path));
    }

    fn settle_empty(
        &self,
        timeout: Duration,
        before_closed: &BTreeMap<PathBuf, u64>,
        targets: &[PathBuf],
        affected: impl Fn(&Path) -> bool,
    ) {
        // Wait for every changed active writer as well as a close on each
        // truncated file, even if a poll raced ahead of IN_MODIFY.
        let state = self.state.lock().expect("write paths");
        let (mut state, _) = self
            .closed
            .wait_timeout_while(state, timeout, |s| {
                s.active.iter().any(|path| affected(path))
                    || targets.iter().any(|path| {
                        s.closed.get(path).copied().unwrap_or(0)
                            == before_closed.get(path).copied().unwrap_or(0)
                    })
            })
            .expect("write close");
        state.active.retain(|path| !affected(path));
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) struct Notifications {
    watcher: Option<notify::RecommendedWatcher>,
    events: mpsc::Receiver<Option<PathBuf>>,
    #[cfg(target_os = "linux")]
    writes: Arc<Writes>,
    #[cfg(unix)]
    detached: Arc<std::sync::Mutex<std::collections::BTreeSet<PathBuf>>>,
    #[cfg(unix)]
    identities: BTreeMap<PathBuf, Option<(u64, u64)>>,
}

#[cfg(not(target_os = "macos"))]
impl Notifications {
    pub(crate) fn new(inputs: &Inputs) -> Self {
        let (send, events) = mpsc::sync_channel(1);
        #[cfg(unix)]
        let detached = Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
        #[cfg(unix)]
        let pending = detached.clone();
        #[cfg(target_os = "linux")]
        let writes = Arc::new(Writes::default());
        #[cfg(target_os = "linux")]
        let progress = writes.clone();
        let watcher = notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
            #[cfg(target_os = "linux")]
            if let Ok(event) = &e {
                progress.observe(event);
            }
            // A rename can detach the subscription even if the same inode
            // returns. Preserve each affected path across coalesced wakeups.
            #[cfg(unix)]
            if let Ok(event) = &e {
                if matches!(
                    event.kind,
                    EventKind::Remove(_) | EventKind::Modify(notify::event::ModifyKind::Name(_))
                ) {
                    pending
                        .lock()
                        .expect("watch paths")
                        .extend(event.paths.iter().cloned());
                }
            }
            let hint = match e {
                Ok(e) if matches!(e.kind, EventKind::Access(_)) => return,
                Ok(mut e) if e.paths.len() == 1 => e.paths.pop(),
                _ => None,
            };
            let _ = send.try_send(hint);
        })
        .ok();

        let mut notifications = Self {
            watcher,
            events,
            #[cfg(target_os = "linux")]
            writes,
            #[cfg(unix)]
            detached,
            #[cfg(unix)]
            identities: inputs
                .files
                .keys()
                .map(|path| (path.clone(), None))
                .collect(),
        };
        #[cfg(not(unix))]
        if let Some(w) = &mut notifications.watcher {
            for path in inputs.files.keys() {
                let _ = w.watch(
                    path.parent().unwrap_or(Path::new(".")),
                    RecursiveMode::NonRecursive,
                );
            }
        }
        notifications.refresh(inputs);
        notifications
    }

    // An atomic save replaces the watched inode even when the bytes match.
    // Subscribe before reading so the next edit can wake us during the scan.
    fn refresh(&mut self, _inputs: &Inputs) {
        #[cfg(unix)]
        if let Some(w) = &mut self.watcher {
            // Release the mutex before calling into the event thread.
            let detached = std::mem::take(&mut *self.detached.lock().expect("watch paths"));
            for (path, watched) in &mut self.identities {
                use std::os::unix::fs::MetadataExt;
                let current = fs::metadata(path)
                    .ok()
                    .filter(fs::Metadata::is_file)
                    .map(|m| (m.dev(), m.ino()));
                if *watched == current && !detached.contains(path) {
                    continue;
                }
                if watched.take().is_some() {
                    let _ = w.unwatch(path);
                }
                if current.is_some() && w.watch(path, RecursiveMode::NonRecursive).is_ok() {
                    *watched = current;
                }
            }
        }
    }

    pub(crate) fn receive(
        &mut self,
        inputs: &Inputs,
        timeout: Duration,
    ) -> (&'static str, Option<PathBuf>, Instant, Refresh) {
        // A notification without a usable path still woke the watcher.
        let (wakeup, hint) = if self.watcher.is_some() {
            match self.events.recv_timeout(timeout) {
                Ok(path) => ("notification", path),
                Err(mpsc::RecvTimeoutError::Timeout) => ("poll", None),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.watcher = None;
                    ("poll", None)
                }
            }
        } else {
            std::thread::sleep(timeout);
            ("poll", None)
        };
        let detected = Instant::now();
        self.refresh(inputs);
        (wakeup, hint, detected, Refresh { elapsed: detected.elapsed(), vnodes: None })
    }

    #[cfg(all(test, unix))]
    fn watched_identity(&self, path: &Path) -> Option<(u64, u64)> {
        self.identities[path]
    }
}

impl Notifications {
    fn stable(&mut self, inputs: &Inputs, before: &Snapshot, check_only: bool) -> bool {
        // A second rename can land while subscribing to the first inode.
        // Arm the final path before validating its bytes.
        self.refresh(inputs);
        // Diagnostics alone may speculate on one source. They reconcile the
        // full graph before publishing. Test runs require full preflight too.
        if check_only && before.len() == inputs.files.len() {
            let mut delta = before
                .iter()
                .filter(|(p, v)| inputs.files.get(*p) != Some(*v));
            if let Some((path, Some(hash))) = delta.next() {
                if inputs.patchable.contains_key(path) && delta.next().is_none() {
                    return inputs.fingerprint(path) == Some(*hash);
                }
            }
        }
        inputs.snapshot() == *before
    }

    pub(crate) fn settle(
        &mut self,
        inputs: &Inputs,
        files: Snapshot,
        check_only: bool,
    ) -> Option<Snapshot> {
        #[cfg(target_os = "linux")]
        let before_closed = self.writes.closed_snapshot();
        #[cfg(not(target_os = "linux"))]
        let before_closed = ();
        self.settle_from(inputs, files, check_only, before_closed)
    }

    fn settle_from(
        &mut self,
        inputs: &Inputs,
        mut files: Snapshot,
        check_only: bool,
        #[cfg(target_os = "linux")] mut before_closed: BTreeMap<PathBuf, u64>,
        #[cfg(not(target_os = "linux"))] _before_closed: (),
    ) -> Option<Snapshot> {
        while files != inputs.files {
            let interval = inputs.settle_time(&files);
            std::thread::sleep(interval);
            // Polls have no hint, and another path's notification can occupy
            // the one-slot channel. Check writes that started during the scan
            // too, sharing one timeout across all changed paths.
            #[cfg(target_os = "linux")]
            {
                if !check_only && interval == TRUNCATE_SETTLE_TIME {
                    let empty = Some(blake3::hash(b""));
                    let targets: Vec<PathBuf> = files
                        .iter()
                        .filter(|&(path, hash)| {
                            *hash == empty
                                && inputs.files.get(path) != Some(hash)
                                && inputs.patchable.contains_key(path)
                        })
                        .map(|(path, _)| path.clone())
                        .collect();
                    self.writes.settle_empty(
                        EMPTY_CLOSE_WAIT - interval,
                        &before_closed,
                        &targets,
                        |path| files.get(path) != inputs.files.get(path),
                    );
                } else {
                    self.writes
                        .settle(WRITE_CLOSE_WAIT, |path| files.get(path) != inputs.files.get(path));
                }
            }
            if self.stable(inputs, &files, check_only) {
                return Some(files);
            }
            // We already observed another edit. Its notification may have
            // coalesced with this one, so rescan before blocking again.
            #[cfg(target_os = "linux")]
            {
                before_closed = self.writes.closed_snapshot();
            }
            files = inputs.snapshot();
        }
        None
    }

    pub(crate) fn wait(&mut self, inputs: &Inputs, check_only: bool) -> Change {
        loop {
            let timeout = if self.watcher.is_some() {
                NOTIFICATION_POLL
            } else {
                Duration::from_millis(120)
            };
            let event = self.receive(inputs, timeout);
            #[cfg(target_os = "macos")]
            let (event, snapshot) = if event.0 == "poll" && self.watcher.is_some() {
                // A write can queue a vnode just after the wait expires, while
                // hashing the fallback snapshot. Consult the kernel again before
                // publishing a poll and leaving the edit's notification behind.
                let before = inputs.snapshot();
                if before == inputs.files {
                    continue;
                }
                let late = self.receive(inputs, Duration::ZERO);
                let matched = late.1.as_ref().is_some_and(|path| {
                    before.get(path) != inputs.files.get(path)
                });
                (if matched { late } else { event }, Some(before))
            } else {
                (event, None)
            };
            let (wakeup, hint, detected, refresh) = event;
            // Only diagnostics may speculate on one source. Tests and live
            // reload always settle the complete snapshot before execution.
            let check = hint.filter(|_| check_only).and_then(|path| {
                #[cfg(target_os = "linux")]
                self.writes.settle(WRITE_CLOSE_WAIT, |active| active == path);
                PendingCheck::from_hint(inputs, path)
            });
            if let Some(check) = check {
                let mut files = inputs.files.clone();
                files.insert(check.path.clone(), Some(check.hash));
                return Change {
                    pending: Some(check),
                    files,
                    wakeup,
                    refresh,
                    settle_ms: detected.elapsed().as_secs_f64() * 1000.0,
                };
            }
            #[cfg(target_os = "linux")]
            let before_closed = self.writes.closed_snapshot();
            #[cfg(not(target_os = "linux"))]
            let before_closed = ();
            #[cfg(target_os = "macos")]
            let before = snapshot.unwrap_or_else(|| inputs.snapshot());
            #[cfg(not(target_os = "macos"))]
            let before = inputs.snapshot();
            if let Some(files) = self.settle_from(inputs, before, check_only, before_closed) {
                return Change {
                    pending: None,
                    files,
                    wakeup,
                    refresh,
                    settle_ms: detected.elapsed().as_secs_f64() * 1000.0,
                };
            }
        }
    }
}

#[cfg(unix)]
pub(crate) fn identity(file: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(file).ok().map(|m| (m.dev(), m.ino()))
}

#[test]
fn package_publication_settles_in_either_order() {
    let mut inputs = Inputs::default();
    let manifest = PathBuf::from("pricing/slime.toml");
    let source = PathBuf::from("pricing/lib.slime");
    let bytes = Some(blake3::hash(b"fn price() {}"));
    inputs.files.insert(manifest.clone(), Some(blake3::hash(b"lib.slime")));
    inputs.files.insert(source.clone(), bytes);
    let mut changed = inputs.files.clone();
    changed.insert(source.clone(), Some(blake3::hash(b"fn price() { }")));
    assert_eq!(inputs.settle_time(&changed), SETTLE_TIME);
    changed.insert(source.clone(), None);
    assert_eq!(inputs.settle_time(&changed), GRAPH_SETTLE_TIME);
    changed.remove(&source);
    assert_eq!(inputs.settle_time(&changed), GRAPH_SETTLE_TIME);
    changed.insert("pricing/published.slime".into(), bytes);
    assert_eq!(inputs.settle_time(&changed), GRAPH_SETTLE_TIME);
    let mut first = inputs.files.clone();
    first.insert(manifest, Some(blake3::hash(b"published.slime")));
    assert_eq!(inputs.settle_time(&first), GRAPH_SETTLE_TIME);
}

#[test]
fn a_superseded_wakeup_settles_without_another_event() {
    let path = std::env::temp_dir().join(format!("slime-settle-{}.slime", std::process::id()));
    fs::write(&path, "original").expect("initial source");
    let mut inputs = Inputs::default();
    inputs.track(path.clone());
    inputs.patchable.insert(path.clone(), (FileId(0), Edition::V05));
    fs::write(&path, "partial").expect("first write");
    let partial = inputs.snapshot();
    fs::write(&path, "complete").expect("finish write");
    let complete = inputs.snapshot();
    // All writes predate subscription. No wakeup can rescue this attempt.
    let mut watcher = Notifications::new(&inputs);
    for check_only in [true, false] {
        assert_eq!(
            watcher.settle(&inputs, partial.clone(), check_only).as_ref(),
            Some(&complete)
        );
    }
    // A transient zero-length write must go through full settling.
    // If it persists, it is still a real revision.
    fs::write(&path, "").expect("truncate");
    let truncated = inputs.snapshot();
    assert!(PendingCheck::from_hint(&inputs, path.clone()).is_none());
    let observed = Instant::now();
    assert_eq!(
        watcher.settle(&inputs, truncated.clone(), false),
        Some(truncated.clone())
    );
    assert!(observed.elapsed() >= TRUNCATE_SETTLE_TIME);
    fs::write(&path, "complete").expect("finish delayed write");
    assert_eq!(
        watcher.settle(&inputs, truncated, true).as_ref(),
        Some(&complete)
    );
    fs::write(&path, "original").expect("undo edit");
    assert_eq!(watcher.settle(&inputs, partial, true), None);
    fs::remove_file(path).expect("clean fixture");
}

#[cfg(target_os = "linux")]
#[test]
fn polling_settles_a_changed_writer_without_consuming_unrelated_writes() {
    use notify::event::{DataChange, ModifyKind};

    let path = std::env::temp_dir().join(format!("slime-poll-save-{}.slime", std::process::id()));
    fs::write(&path, "// original").expect("original");
    let mut inputs = Inputs::default();
    inputs.track(path.clone());
    let other = path.with_extension("unrelated");
    // Simulate a poll after IN_MODIFY with no hint. Withhold CLOSE_WRITE
    // to exercise the bounded timeout without relying on kernel scheduling.
    let mut watcher = Notifications::new(&Inputs::default());
    fs::write(&path, "// replacement").expect("edit");
    let event = notify::Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
        .add_path(path.clone())
        .add_path(other.clone());
    watcher.writes.observe(&event);
    let changed = inputs.snapshot();
    assert_eq!(watcher.settle(&inputs, changed.clone(), false), Some(changed));
    let active = watcher.writes.state.lock().expect("write paths");
    assert_eq!(active.active.iter().collect::<Vec<_>>(), vec![&other]);
    fs::remove_file(path).expect("clean fixture");
}

#[cfg(target_os = "linux")]
#[test]
fn poll_before_modify_waits_for_delayed_close_on_empty_source() {
    use std::io::Write;
    let path = std::env::temp_dir().join(format!("slime-poll-empty-{}.slime", std::process::id()));
    fs::write(&path, "// original").expect("original");
    let inputs = Inputs::single(
        path.to_str().expect("source path"),
        "// original",
        Manifest::source_edition(&path).expect("source edition"),
        None,
    )
    .expect("single-file inputs");
    let mut watcher = Notifications::new(&inputs);
    let before_closed = watcher.writes.closed_snapshot();
    let mut writer = fs::File::create(&path).expect("truncate");
    let empty = inputs.snapshot();
    assert_eq!(empty[&path], Some(blake3::hash(b"")));
    // Simulate a poll snapshotting zero bytes before notify delivers IN_MODIFY.
    watcher.writes.state.lock().expect("write paths").active.clear();
    let mut expected = inputs.files.clone();
    expected.insert(path.clone(), Some(blake3::hash(b"// finished")));
    std::thread::scope(|scope| {
        scope.spawn(move || {
            // Exceed NOTIFICATION_POLL (250 ms) to verify EMPTY_CLOSE_WAIT.
            std::thread::sleep(Duration::from_millis(300));
            writer.write_all(b"// finished").expect("finish write");
        });
        assert_eq!(
            watcher.settle_from(&inputs, empty, false, before_closed),
            Some(expected)
        );
    });
    fs::remove_file(path).expect("clean fixture");
}

#[cfg(target_os = "linux")]
#[test]
fn an_in_place_save_waits_for_close_before_testing_a_partial_file() {
    use std::io::Write;
    let source = std::env::temp_dir().join(format!("slime-in-place-{}.slime", std::process::id()));
    fs::write(&source, "// original").expect("original");
    let inputs = Inputs::single(
        source.to_str().expect("source path"),
        "// original",
        Manifest::source_edition(&source).expect("source edition"),
        None,
    )
    .expect("single-file inputs");
    let mut watcher = Notifications::new(&inputs);
    let mut writer = fs::File::create(&source).expect("truncate");
    writer.write_all(b"// partial").expect("first part");
    std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            writer.write_all(b" completed").expect("second part");
        });
        let change = watcher.wait(&inputs, false);
        assert_eq!(
            change.files[&source],
            Some(blake3::hash(b"// partial completed"))
        );
    });
    // A truncate can outlive the normal close wait, even for a tiny leaf.
    // A transient empty digest must not force a full package rebuild.
    let mut slow = fs::File::create(&source).expect("truncate before a stalled save");
    std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(130));
            slow.write_all(b"// delayed").expect("finish stalled write");
        });
        let change = watcher.wait(&inputs, false);
        assert_eq!(change.files[&source], Some(blake3::hash(b"// delayed")));
    });
    // A descriptor left open still delivers the new bytes.
    let mut writer = fs::File::create(&source).expect("reopen");
    writer.write_all(b"// retained").expect("retained edit");
    let change = watcher.wait(&inputs, false);
    assert_eq!(change.files[&source], Some(blake3::hash(b"// retained")));
    fs::remove_file(source).expect("remove");
}

#[cfg(unix)]
#[test]
fn identical_atomic_save_keeps_the_next_edit_subscribed() {
    let root = std::env::temp_dir().join(format!(
        "slime-watch-identical-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("timestamp")
            .as_nanos()
    ));
    fs::create_dir(&root).expect("fixture");
    let source = root.join("main.slime");
    let stage = root.join("stage");
    fs::write(&source, "// original").expect("original");
    let mut inputs = Inputs::single(
        source.to_str().expect("source path"),
        "// original",
        Manifest::source_edition(&source).expect("source edition"),
        None,
    )
    .expect("single-file inputs");
    let (old, _) = inputs.resident(&source).expect("original handle");
    let mut watcher = Notifications::new(&inputs);
    let original = identity(&source);
    fs::write(&stage, "// original").expect("identical bytes");
    fs::rename(stage, &source).expect("save");
    assert_ne!(identity(&source), original);
    assert_eq!(watcher.receive(&inputs, Duration::from_secs(5)).0, "notification");
    assert_eq!(watcher.watched_identity(&source), identity(&source));
    assert_eq!(inputs.snapshot(), inputs.files);
    let (new, _) = inputs.resident(&source).expect("replacement handle");
    assert_ne!(new.identity, old.identity);
    assert_eq!(Some(new.identity), identity(&source));
    assert!(Arc::ptr_eq(
        &new,
        &inputs.resident(&source).expect("reused handle").0
    ));
    // A second save can finish after receive() armed the identical
    // replacement but before the first read observes the changed bytes.
    let stage = root.join("second");
    fs::write(&stage, "// second").expect("next contents");
    fs::rename(stage, &source).expect("second save");
    let before = inputs.snapshot();
    assert_ne!(watcher.watched_identity(&source), identity(&source));
    assert!(watcher.stable(&inputs, &before, true));
    assert_eq!(watcher.watched_identity(&source), identity(&source));
    inputs.files = before;
    fs::write(&source, "// modified").expect("edit");
    assert_eq!(watcher.wait(&inputs, true).wakeup, "notification");
}

#[test]
fn resident_lock_digest_requires_exact_sources_and_membership() {
    let root = std::env::temp_dir().join(format!(
        "slime-watch-lock-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("timestamp")
            .as_nanos()
    ));
    let dep = root.join("dep");
    fs::create_dir_all(&dep).expect("nested package");
    let mut inputs = Inputs::default();
    let mut sources = slime_diagnostics::SourceMap::new();
    for dir in [&root, &dep] {
        let manifest = dir.join("slime.toml");
        fs::write(&manifest, "[package]\n").expect("manifest");
        inputs.track(manifest);
    }
    let leaf = dep.join("lib.slime");
    let id = sources.add_file("dep/lib.slime", "");
    inputs.patchable.insert(leaf.clone(), (id, Edition::V05));
    let other = root.join("unlinked.slime");
    fs::write(&other, "// no source map entry").expect("unlinked file");
    inputs.track(other);
    for number in [9, 1001, 5] {
        let text = format!("fn price() -> i32 {{ {number} }}\n");
        fs::write(&leaf, &text).expect("save");
        inputs.track(leaf.clone());
        assert!(inputs.package_digest(&root, &sources).is_none());
        sources.replace_source(id, text).expect("resident update");
        for dir in [&root, &dep] {
            let direct = slime_pkg::hash_package_dir(dir).expect("disk digest");
            assert_eq!(inputs.package_digest(dir, &sources), Some(direct));
        }
    }
    fs::write(dep.join("added.slime"), "").expect("new source");
    assert!(inputs.package_digest(&root, &sources).is_none());
}

#[cfg(unix)]
#[test]
fn every_dependency_alias_must_still_resolve_to_its_compiled_root() {
    use std::os::unix::fs::symlink;

    let base = std::env::temp_dir().join(format!(
        "slime-watch-aliases-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("timestamp")
            .as_nanos()
    ));
    fs::create_dir_all(base.join("app/src")).expect("fixture");
    let base = base.canonicalize().expect("canonical fixture");
    let app = base.join("app");
    let current = base.join("current");
    symlink(&app, &current).expect("root alias");
    fs::write(
        app.join("slime.toml"),
        "[package]\nname = \"app\"\n[dependencies]\nleft = \"left\"\nright = \"right\"\ndirect = \"../original\"\n",
    )
    .expect("app manifest");
    fs::write(app.join("src/lib.slime"), "pub fn run() -> i32 { 1 }").expect("app source");
    for name in ["original", "other"] {
        let dir = base.join(name);
        fs::create_dir_all(dir.join("src")).expect("dependency");
        fs::write(dir.join("slime.toml"), "[package]\nname = \"dep\"\n").expect("dep manifest");
        fs::write(dir.join("src/lib.slime"), "pub fn value() -> i32 { 7 }").expect("source");
    }
    for alias in ["left", "right"] {
        symlink(base.join("original"), app.join(alias)).expect("dependency alias");
    }
    let pkg = slime_pkg::compile_package(&current, &Default::default()).expect("linked fixture");
    let mut inputs = Inputs::package(&pkg, false).expect("watch inputs");
    assert_eq!(inputs.snapshot(), inputs.files);
    let aliases = &pkg.graph.packages["dep"].resolution_aliases;
    assert_eq!(aliases, &[app.join("left"), app.join("right")]);
    assert_eq!(pkg.graph.packages["app"].resolution_aliases, [current]);

    // Model a retargeted alias without touching any original file.
    let replacement = app.join("replacement");
    symlink(base.join("other"), &replacement).expect("replacement alias");
    let edge = inputs
        .aliases
        .iter()
        .position(|(path, _)| *path == app.join("right"))
        .expect("second edge");
    inputs.aliases[edge].0 = replacement;
    assert_eq!(inputs.tracked_files(), inputs.files);
    assert_ne!(inputs.snapshot(), inputs.files);
    inputs.aliases[edge].0 = app.join("absent");
    assert_ne!(inputs.snapshot(), inputs.files);
}

#[cfg(unix)]
#[test]
fn directory_symlink_cannot_preserve_a_lost_package_member() {
    let root = std::env::temp_dir().join(format!(
        "slime-watch-membership-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("timestamp")
            .as_nanos()
    ));
    fs::create_dir_all(root.join(".storage")).expect("fixture");
    let root = root.canonicalize().expect("canonical fixture");
    let storage = root.join(".storage");
    let dep = root.join("dep");
    std::os::unix::fs::symlink(&storage, &dep).expect("replacement directory");
    let leaf = dep.join("lib.slime");
    fs::write(&leaf, "pub fn count() -> i32 { 1 }").expect("source");
    for dir in [&root, &dep] {
        fs::write(dir.join("slime.toml"), "[package]\n").expect("manifest");
    }

    // Model the compiled snapshot before dep became a directory symlink.
    // The old source is still readable, even with the same inode and bytes.
    let mut inputs = Inputs::default();
    inputs.roots.insert("app".into(), root.clone());
    inputs.track(root.join("slime.toml"));
    inputs.track(leaf.clone());
    inputs.record_member(&Arc::from(root.as_path()), &leaf);
    inputs.open_sources();
    assert_eq!(inputs.tracked_files(), inputs.files);
    assert!(!inputs.snapshot().contains_key(&leaf));

    // An explicit nested root restores the union of paths, but the parent
    // package still lost its member. Either package registration order works.
    inputs.roots.insert("dep".into(), dep.clone());
    inputs.track(dep.join("slime.toml"));
    for order in [[&root, &dep], [&dep, &root]] {
        inputs.members.clear();
        for dir in order {
            inputs.record_member(&Arc::from(dir.as_path()), &leaf);
        }
        assert_eq!(inputs.tracked_files(), inputs.files);
        assert_ne!(inputs.snapshot(), inputs.files);
    }

    // Even an independent root must retain its canonical location.
    inputs.members.clear();
    inputs.record_member(&Arc::from(dep.as_path()), &leaf);
    assert_ne!(inputs.snapshot(), inputs.files);
}

#[test]
fn parallel_snapshot_matches_disk_across_replacements_and_membership_changes() {
    let root = std::env::temp_dir().join(format!(
        "slime-watch-snapshot-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("timestamp")
            .as_nanos()
    ));
    let mut inputs = Inputs::default();
    let mut paths = Vec::new();
    for n in 0..13 {
        let dir = root.join(format!("pkg{n}"));
        fs::create_dir_all(&dir).expect("package");
        let dir = dir.canonicalize().expect("canonical package");
        inputs.roots.insert(format!("pkg{n}"), dir.clone());
        let manifest = dir.join("slime.toml");
        fs::write(&manifest, "[package]\n").expect("manifest");
        inputs.track(manifest);
        let path = dir.join("lib.slime");
        fs::write(&path, format!("// original {n}")).expect("source");
        inputs.track(path.clone());
        inputs.record_member(&Arc::from(dir.as_path()), &path);
        inputs
            .patchable
            .insert(path.clone(), (FileId(n), Edition::V05));
        paths.push(path);
    }
    #[cfg(unix)]
    inputs.open_sources();
    let compare = |inputs: &mut Inputs, expected: &Snapshot| {
        for workers in [1, 2, 3, 4] {
            inputs.source_workers = workers;
            assert_eq!(&inputs.snapshot(), expected);
        }
    };
    let mut expected = inputs.files.clone();
    compare(&mut inputs, &expected);
    #[cfg(unix)]
    {
        use std::io::{Seek, SeekFrom};
        let path = &paths[0];
        let (handle, _) = inputs.resident(path).expect("resident source");
        let mut file = &handle.file;
        file.seek(SeekFrom::Start(3)).expect("shared offset");
        let original = fs::read(path).expect("original");
        let mut large = vec![b'x'; 256 * 1024 + 1];
        for suffix in *b"ab" {
            *large.last_mut().expect("suffix") = suffix;
            fs::write(path, &large).expect("multi-buffer source");
            assert_eq!(inputs.fingerprint(path), Some(blake3::hash(&large)));
            assert_eq!(inputs.read(path).as_deref(), Some(large.as_slice()));
        }
        fs::write(path, []).expect("truncate");
        assert_eq!(inputs.fingerprint(path), Some(blake3::hash(&[])));
        assert_eq!(file.stream_position().expect("offset"), 3);
        fs::write(path, original).expect("restore");
    }
    for (i, path) in paths.iter().enumerate() {
        let new = format!("// modified {i}");
        assert_eq!(fs::metadata(path).expect("old").len(), new.len() as u64);
        if i % 2 == 0 {
            let replacement = path.with_extension("tmp");
            fs::write(&replacement, &new).expect("replacement");
            fs::rename(replacement, path).expect("atomic save");
        } else {
            fs::write(path, &new).expect("in-place save");
        }
        expected.insert(path.clone(), Some(blake3::hash(new.as_bytes())));
    }
    let root = root.canonicalize().expect("canonical workspace");
    let added = root.join("pkg6/added.slime");
    fs::write(&added, "// added").expect("added source");
    expected.insert(added, Some(blake3::hash(b"// added")));
    let manifest = root.join("pkg4/slime.toml");
    fs::write(&manifest, "[package]\n# changed\n").expect("manifest edit");
    expected.insert(manifest, Some(blake3::hash(b"[package]\n# changed\n")));
    compare(&mut inputs, &expected);

    // Replace the directory itself while its old file and directory handles
    // remain live. No pre-existing name changed contents. Only a fresh
    // enumeration of the new directory can observe this extra module.
    let current = root.join("pkg2");
    let old = root.join(".old-pkg2");
    fs::rename(&current, &old).expect("detach old package");
    fs::create_dir_all(current.join("src")).expect("replacement directory");
    for file in ["lib.slime", "slime.toml"] {
        fs::copy(old.join(file), current.join(file)).expect("same bytes");
    }
    let new = current.join("src/new.slime");
    fs::write(&new, "// new module").expect("nested source");
    expected.insert(new.clone(), Some(blake3::hash(b"// new module")));
    compare(&mut inputs, &expected);
    fs::rename(&new, current.join(".hidden.slime")).expect("hide module");
    expected.remove(&new);
    compare(&mut inputs, &expected);
}

#[test]
fn speculative_check_rejects_a_superseded_patch_and_rearms_the_new_path() {
    let root = std::env::temp_dir().join(format!("slime-watch-gap-{}", std::process::id()));
    fs::create_dir(&root).expect("exclusive fixture");
    let path = root.join("leaf.slime");
    let next = root.join("pending");
    fs::write(&path, "original").expect("initial source");
    let mut inputs = Inputs::default();
    inputs.track(path.clone());
    inputs.patchable.insert(path.clone(), (FileId(0), Edition::V05));
    #[cfg(unix)]
    inputs.open_sources();
    let mut watcher = Notifications::new(&inputs);
    assert!(PendingCheck::from_hint(&inputs, path.clone()).is_none());
    fs::write(&path, "draft").expect("first write");
    let draft = PendingCheck::from_hint(&inputs, path.clone()).expect("changed bytes");
    inputs.files.insert(path.clone(), Some(draft.hash));
    fs::write(&next, "final").expect("second write");
    fs::rename(&next, &path).expect("replace during patch");
    assert!(!draft.confirm(&mut watcher, &inputs));
    #[cfg(unix)]
    assert_eq!(watcher.watched_identity(&path), identity(&path));
    let current = PendingCheck::from_hint(&inputs, path.clone()).expect("current source");
    let observed = current.observed;
    inputs.files.insert(path.clone(), Some(current.hash));
    assert!(current.confirm(&mut watcher, &inputs));
    assert!(observed.elapsed() >= SETTLE_TIME);
    fs::write(&path, "next").expect("locked edit");
    inputs.locked = true;
    assert!(PendingCheck::from_hint(&inputs, path).is_none());
}

#[cfg(unix)]
#[test]
fn a_pipe_cannot_block_watch_refresh_or_fallback_reads() {
    let root = std::env::temp_dir().join(format!("slime-watch-pipe-{}", std::process::id()));
    fs::create_dir(&root).expect("exclusive fixture");
    let path = root.join("main.slime");
    let stage = root.join("pending");
    fs::write(&path, "original").expect("initial source");
    let mut inputs = Inputs::default();
    inputs.track(path.clone());
    inputs.open_sources();
    let mut watcher = Notifications::new(&inputs);
    assert!(std::process::Command::new("mkfifo")
        .arg(&stage)
        .status()
        .expect("mkfifo")
        .success());
    fs::rename(&stage, &path).expect("replace source");
    watcher.refresh(&inputs);
    assert!(watcher.watched_identity(&path).is_none());
    assert!(read_watched_text(path.to_str().expect("fixture path")).is_err());
    assert!(inputs.read(&path).is_none());
    assert!(inputs.fingerprint(&path).is_none());
    fs::write(&stage, "restored").expect("restore source");
    fs::rename(&stage, &path).expect("replace pipe");
    watcher.refresh(&inputs);
    assert_eq!(watcher.watched_identity(&path), identity(&path));
    assert_eq!(inputs.read(&path).as_deref(), Some(b"restored".as_slice()));
}

#[cfg(unix)]
#[test]
fn uncached_read_rejects_an_atomic_replacement_before_returning() {
    let root = std::env::temp_dir().join(format!("slime-watch-read-{}", std::process::id()));
    fs::create_dir(&root).expect("exclusive fixture");
    let source = root.join("main.slime");
    let stage = root.join("stage");
    fs::write(&source, "old").expect("original");
    fs::write(&stage, "new").expect("stage");
    let stale = read_current(&source, |file, len| {
        assert_eq!(len, 3);
        fs::rename(&stage, &source).expect("save during read");
        let hash = hash_reader(file)?;
        assert_eq!(hash, blake3::hash(b"old"));
        Some(hash)
    });
    assert!(stale.is_none());
    assert_eq!(read_source(&source).as_deref(), Some(b"new".as_slice()));
    assert_eq!(digest(&source), Some(blake3::hash(b"new")));
    fs::remove_dir_all(root).expect("clean fixture");
}
