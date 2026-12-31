//! A vnode subscription uses the same descriptor as its source reader.
//! Update only replaced inodes. Keeping unrelated registrations in place
//! preserves pending events while the editor saves several files.
use super::{identity, Inputs, Refresh, SourceHandle, VnodeRefresh};
use nix::errno::Errno;
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
use nix::sys::resource::{getrlimit, Resource};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

pub(super) fn file_budget() -> usize {
    // Leave room for package discovery, temporary files, and replacement
    // descriptors. Unsubscribed files still take part in full snapshots.
    getrlimit(Resource::RLIMIT_NOFILE).map_or(96, |(soft, _)| (soft as usize).saturating_sub(32))
}

// Sources outside the resident reader budget may still have a readable
// vnode registration. Borrow it without keeping descriptors alive after
// the watcher detaches, falls back to polling, or reaches its file limit.
#[derive(Default)]
pub(super) struct VnodeReaders(Mutex<std::collections::HashMap<PathBuf, Weak<SourceHandle>>>);

impl VnodeReaders {
    pub(super) fn get(&self, path: &Path) -> Option<Arc<SourceHandle>> {
        self.0.lock().ok()?.get(path)?.upgrade()
    }

    fn remember(&self, path: &Path, handle: &Arc<SourceHandle>) {
        if let Ok(mut readers) = self.0.lock() {
            readers.insert(path.to_owned(), Arc::downgrade(handle));
        }
    }
}

#[path = "watch_descriptors.rs"]
mod descriptors;

const OPEN_WIDTH: usize = 4;
type Replacement = (usize, Option<(u64, u64)>);

struct Entry {
    path: PathBuf,
    handle: Option<Arc<SourceHandle>>,
}

pub(crate) struct Notifications {
    pub(super) watcher: Option<Kqueue>,
    files: Vec<Entry>,
    editor: bool,
}

fn registration(fd: i32, index: usize, flags: EvFlags) -> KEvent {
    KEvent::new(
        fd as usize,
        EventFilter::EVFILT_VNODE,
        flags,
        FilterFlag::NOTE_WRITE
            | FilterFlag::NOTE_EXTEND
            | FilterFlag::NOTE_ATTRIB
            | FilterFlag::NOTE_DELETE
            | FilterFlag::NOTE_RENAME
            | FilterFlag::NOTE_REVOKE
            | FilterFlag::NOTE_LINK,
        0,
        index as isize,
    )
}

impl Notifications {
    pub(crate) fn new(inputs: &Inputs) -> Self {
        let mut notifications = Self {
            watcher: Kqueue::new().ok(),
            editor: false,
            files: inputs
                .files
                .keys()
                .take(file_budget())
                .map(|path| Entry {
                    path: path.clone(),
                    handle: None,
                })
                .collect(),
        };
        notifications.refresh(inputs);
        notifications
    }

    #[cfg(test)]
    pub(super) fn watched_identity(&self, path: &std::path::Path) -> Option<(u64, u64)> {
        Some(
            self.files
                .iter()
                .find(|e| e.path == path)?
                .handle
                .as_ref()?
                .identity,
        )
    }

    pub(crate) fn enable_editor_channel(&mut self) {
        self.editor = descriptors::enabled();
    }

    fn disable(&mut self) {
        self.watcher = None;
        self.files.clear();
    }

    fn acquire(
        &self,
        inputs: &Inputs,
        group: &[Replacement],
        offers: &[Arc<SourceHandle>],
    ) -> [Option<Arc<SourceHandle>>; OPEN_WIDTH] {
        let files = &self.files;
        let acquire = |&(index, current): &Replacement| {
            let id = current?;
            let path = &files[index].path;
            if !offers.is_empty()
                && inputs.patchable.contains_key(path)
                && !inputs.assets.contains_key(path)
            {
                if let Some(handle) = descriptors::matching(offers, path, id) {
                    if let Some(slot) = inputs.handles.get(path) {
                        *slot.lock().ok()? = Arc::clone(&handle);
                    }
                    return Some(handle);
                }
            }
            // The scan just resolved this path. A new descriptor must
            // still match that identity, and every read checks it again.
            if let Some(slot) = inputs.handles.get(path) {
                let mut handle = slot.lock().ok()?;
                return SourceHandle::renew(&mut handle, path, id);
            }
            SourceHandle::open(path)
                .filter(|handle| handle.identity == id)
                .map(Arc::new)
        };
        let mut handles = std::array::from_fn(|_| None);
        if group.len() == 1 || group.iter().all(|&(i, _)| files[i].handle.is_none()) {
            for (slot, change) in handles.iter_mut().zip(group) {
                *slot = acquire(change);
            }
        } else {
            std::thread::scope(|scope| {
                let mut jobs = Vec::new();
                for (slot, change) in group.iter().enumerate().skip(1) {
                    match std::thread::Builder::new().spawn_scoped(scope, move || acquire(change)) {
                        Ok(job) => jobs.push((slot, job)),
                        Err(_) => handles[slot] = acquire(change),
                    }
                }
                handles[0] = acquire(&group[0]);
                for (slot, job) in jobs {
                    handles[slot] = job.join().expect("watch replacement worker");
                }
            });
        }
        handles
    }

    pub(super) fn refresh(&mut self, inputs: &Inputs) -> Option<VnodeRefresh> {
        let queue = self.watcher.as_ref()?;
        let mut stats = VnodeRefresh::default();
        let scan = Instant::now();
        let mut changes = Vec::new();
        for (index, entry) in self.files.iter().enumerate() {
            let current = identity(&entry.path);
            if entry.handle.as_ref().map(|h| h.identity) != current {
                changes.push((index, current));
            }
        }
        stats.identity = scan.elapsed();
        stats.changed = changes.len();

        // Offers are advisory. Read only when the scan observed a replacement,
        // before locking any resident readers. Stale or unused offers drop here.
        let offers = if self.editor && !changes.is_empty() {
            let start = Instant::now();
            let handles = descriptors::drain();
            stats.acquire += start.elapsed();
            handles
        } else {
            Vec::new()
        };

        // Independent replacements can block on the first open. Keep the
        // single-save path inline and bound extra descriptors and workers.
        // Retry once if another atomic save lands between scanning and EV_ADD
        // so the subscription does not stay detached until the next poll.
        for attempt in 0..2 {
            let group_offers = if attempt == 0 { offers.as_slice() } else { &[] };
            let mut retry = Vec::new();
            for group in changes.chunks(OPEN_WIDTH) {
                let start = Instant::now();
                let handles = self.acquire(inputs, group, group_offers);
                stats.acquire += start.elapsed();
                let register = Instant::now();
                let mut recheck = Duration::ZERO;
                for (&(index, current), handle) in group.iter().zip(handles) {
                    let entry = &mut self.files[index];
                    if let Some(old) = entry.handle.take() {
                        let remove = registration(old.file.as_raw_fd(), index, EvFlags::EV_DELETE);
                        let _ = queue.kevent(&[remove], &mut [], None);
                    }
                    let Some(handle) = handle else {
                        if attempt == 0 && current.is_some() {
                            if let Some(latest) = identity(&entry.path) {
                                retry.push((index, Some(latest)));
                            }
                        }
                        continue;
                    };
                    if group_offers.iter().any(|offer| Arc::ptr_eq(offer, &handle)) {
                        stats.adopted += 1;
                    }
                    let add = registration(
                        handle.file.as_raw_fd(),
                        index,
                        EvFlags::EV_ADD | EvFlags::EV_CLEAR,
                    );
                    if queue.kevent(&[add], &mut [], None).is_err() {
                        self.disable();
                        return None;
                    }
                    if !inputs.handles.contains_key(&entry.path)
                        && !inputs.assets.contains_key(&entry.path)
                    {
                        inputs.vnode_readers.remember(&entry.path, &handle);
                    }
                    let installed = handle.identity;
                    entry.handle = Some(handle);
                    if attempt == 0 {
                        let check = Instant::now();
                        let latest = identity(&entry.path);
                        let elapsed = check.elapsed();
                        stats.identity += elapsed;
                        recheck += elapsed;
                        if latest != Some(installed) {
                            retry.push((index, latest));
                        }
                    }
                }
                stats.register += register.elapsed().saturating_sub(recheck);
            }
            if retry.is_empty() {
                break;
            }
            changes = retry;
        }
        Some(stats)
    }

    pub(crate) fn receive(
        &mut self,
        inputs: &Inputs,
        timeout: Duration,
    ) -> (&'static str, Option<PathBuf>, Instant, Refresh) {
        let mut hint = None;
        let mut wakeup = "poll";
        if let Some(queue) = &self.watcher {
            let mut events = [registration(0, 0, EvFlags::empty())];
            let limit = nix::libc::timespec {
                tv_sec: timeout.as_secs() as _,
                tv_nsec: timeout.subsec_nanos().into(),
            };
            match queue.kevent(&[], &mut events, Some(limit)) {
                Ok(0) | Err(Errno::EINTR) => {}
                Ok(_) if !events[0].flags().contains(EvFlags::EV_ERROR) => {
                    wakeup = "notification";
                    hint = self
                        .files
                        .get(events[0].udata() as usize)
                        .map(|e| e.path.clone());
                }
                _ => self.disable(),
            }
        }
        if self.watcher.is_none() {
            std::thread::sleep(timeout);
        }
        let detected = Instant::now();
        let vnodes = self.refresh(inputs);
        (
            wakeup,
            hint,
            detected,
            Refresh {
                elapsed: detected.elapsed(),
                vnodes,
            },
        )
    }
}

// Keep directory streams open alongside source readers. Re-enumerate every
// entry on every scan, including scans without any vnode notifications.
#[derive(Default)]
pub(super) struct Directories(std::sync::Mutex<std::collections::HashMap<PathBuf, Directory>>);

struct Directory {
    stream: nix::dir::Dir,
    identity: (u64, u64),
}

impl Directories {
    pub(super) fn read(
        &self,
        path: &std::path::Path,
        files: usize,
    ) -> Option<Vec<(std::ffi::OsString, slime_pkg::SourceKind)>> {
        use nix::dir::{Dir, Type};
        use nix::fcntl::OFlag;
        use nix::sys::stat::Mode;
        use slime_pkg::SourceKind;
        use std::os::unix::ffi::OsStrExt;

        let mut cache = self.0.lock().ok()?;
        let current = identity(path)?;
        if cache
            .get(path)
            .is_none_or(|entry| entry.identity != current)
        {
            cache.remove(path);
            if cache.len() >= file_budget().saturating_sub(files).min(128) {
                return None;
            }
            let flags = OFlag::O_DIRECTORY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW;
            let stream = Dir::open(path, flags, Mode::empty()).ok()?;
            let meta = nix::sys::stat::fstat(&stream).ok()?;
            if (meta.st_dev as u64, meta.st_ino) != current {
                return None;
            }
            cache.insert(
                path.to_owned(),
                Directory {
                    stream,
                    identity: current,
                },
            );
        }
        let mut entries = Vec::new();
        for item in cache.get_mut(path)?.stream.iter() {
            let item = item.ok()?;
            let name = std::ffi::OsStr::from_bytes(item.file_name().to_bytes());
            let kind = match item.file_type()? {
                Type::File => SourceKind::File,
                Type::Directory => SourceKind::Directory,
                _ => SourceKind::Other,
            };
            entries.push((name.to_owned(), kind));
        }
        (identity(path) == Some(current)).then_some(entries)
    }
}

#[test]
fn in_place_write_during_poll_scan_delivers_the_rearmed_vnode() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("slime-rearm-{}", std::process::id()));
    fs::create_dir(&root).expect("fixture");
    let path = root.join("main.slime");
    let stage = root.join("stage");
    fs::write(&path, "// same").expect("source");
    let mut inputs = Inputs::default();
    inputs.track(path.clone());
    inputs.open_sources();
    let mut watcher = Notifications::new(&inputs);
    let old = watcher.watched_identity(&path).expect("initial vnode");
    fs::write(&stage, "// same").expect("stage");
    fs::rename(&stage, &path).expect("save");
    let save = watcher.receive(&inputs, Duration::from_secs(5));
    assert_eq!(save.0, "notification");
    assert_eq!(inputs.snapshot(), inputs.files);
    assert_ne!(identity(&path), Some(old));
    assert_eq!(watcher.watched_identity(&path), identity(&path));

    // Hold the reader across the timeout. The write is visible to the
    // snapshot and has queued a vnode event by the time the scan resumes.
    std::thread::scope(|scope| {
        let lock = inputs.handles[&path].lock().expect("reader");
        let worker = scope.spawn(|| watcher.wait(&inputs, true));
        std::thread::sleep(super::NOTIFICATION_POLL + Duration::from_millis(100));
        fs::write(&path, "// edited").expect("in-place save");
        drop(lock);
        let change = worker.join().expect("watcher");
        assert_eq!(change.files, inputs.snapshot());
        assert_eq!(change.wakeup, "notification");
    });
    assert_eq!(watcher.receive(&inputs, Duration::ZERO).0, "poll");

    // A file outside the subscription set still depends on real polling.
    inputs.files = inputs.snapshot();
    let extra = root.join("unwatched.slime");
    fs::write(&extra, "// old").expect("unwatched file");
    inputs.track(extra.clone());
    fs::write(&extra, "// new").expect("unwatched edit");
    let change = watcher.wait(&inputs, true);
    assert_eq!(change.wakeup, "poll");
    assert_eq!(change.files, inputs.snapshot());
    fs::remove_dir_all(root).expect("remove fixture");
}

#[test]
fn rearm_simultaneous_replacements_before_reconciling() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("slime-watch-group-{}", std::process::id()));
    fs::create_dir(&root).expect("exclusive fixture");
    let mut inputs = Inputs::default();
    for i in 0..10 {
        let path = root.join(format!("{i}.slime"));
        fs::write(&path, "// original").expect("initial source");
        inputs.track(path);
    }
    inputs.open_sources();
    let mut watcher = Notifications::new(&inputs);
    let mut expected = inputs.files.clone();
    for (i, (path, hash)) in expected.iter_mut().enumerate() {
        // Span multiple worker groups with an unchanged inode, one
        // identical replacement, and eight files with differing bytes.
        if i == 0 {
            continue;
        }
        let text = if i == 1 {
            "// original".to_owned()
        } else {
            format!("// saved {i}")
        };
        let stage = root.join("stage");
        fs::write(&stage, &text).expect("stage replacement");
        fs::rename(&stage, path).expect("publish replacement");
        *hash = Some(blake3::hash(text.as_bytes()));
    }
    let change = watcher.wait(&inputs, false);
    assert_eq!(change.wakeup, "notification");
    assert_eq!(
        change.refresh.vnodes.expect("active vnode watcher").changed,
        9
    );
    assert_eq!(change.files, expected);
    for path in expected.keys() {
        assert_eq!(watcher.watched_identity(path), identity(path));
    }
    inputs.files = expected;
    fs::write(root.join("1.slime"), "// second edit").expect("second edit");
    let next = watcher.wait(&inputs, false);
    assert_eq!(next.wakeup, "notification");
    assert_eq!(next.files, inputs.snapshot());
    fs::remove_dir_all(root).expect("clean fixture");
}

#[test]
fn borrowed_vnode_reader_tracks_atomic_replacements_without_retaining_the_watch() {
    use std::fs;
    let root = std::env::temp_dir().join(format!(
        "slime-watch-overflow-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    ));
    fs::create_dir(&root).expect("fixture");
    let source = root.join("last.slime");
    let stage = root.join("stage");
    let mut inputs = Inputs::default();
    // A watched source without a resident slot has the same behavior
    // regardless of the machine's descriptor limit.
    fs::write(&source, "old").expect("initial source");
    inputs.track(source.clone());
    let mut watcher = Notifications::new(&inputs);
    let (old, _) = inputs.resident(&source).expect("borrowed reader");
    assert!(Arc::ptr_eq(
        &old,
        watcher.files[0].handle.as_ref().expect("vnode")
    ));
    fs::write(&stage, "new").expect("replacement");
    fs::rename(&stage, &source).expect("atomic save");

    // Even a still-live old reader cannot authorize the replacement's bytes.
    assert!(inputs.resident(&source).is_none());
    assert_eq!(inputs.read(&source).expect("fallback"), b"new");
    let change = watcher.wait(&inputs, false);
    assert_eq!(change.files[&source], Some(blake3::hash(b"new")));
    let (new, _) = inputs.resident(&source).expect("new reader");
    assert_ne!(old.identity, new.identity);
    assert!(Arc::ptr_eq(
        &new,
        watcher.files[0].handle.as_ref().expect("new vnode")
    ));
    drop(new);
    watcher.disable();
    assert!(inputs.resident(&source).is_none());
    assert_eq!(inputs.snapshot(), change.files);
}
