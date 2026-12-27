//! A vnode subscription uses the same descriptor as its source reader.
//! Update only replaced inodes. Keeping unrelated registrations in place
//! preserves pending events while the editor saves several files.
use super::{identity, Inputs, SourceHandle};
use nix::errno::Errno;
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
use nix::sys::resource::{getrlimit, Resource};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) fn file_budget() -> usize {
    // Leave room for package discovery, temporary files, and replacement
    // descriptors. Unsubscribed files still take part in full snapshots.
    getrlimit(Resource::RLIMIT_NOFILE).map_or(96, |(soft, _)| (soft as usize).saturating_sub(32))
}

struct Entry {
    path: PathBuf,
    handle: Option<Arc<SourceHandle>>,
}

pub(crate) struct Notifications {
    pub(super) watcher: Option<Kqueue>,
    files: Vec<Entry>,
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

    fn disable(&mut self) {
        self.watcher = None;
        self.files.clear();
    }

    pub(super) fn refresh(&mut self, inputs: &Inputs) {
        let Some(queue) = &self.watcher else { return };
        for (index, entry) in self.files.iter_mut().enumerate() {
            let path = &entry.path;
            let current = identity(path);
            if entry.handle.as_ref().map(|file| file.identity) == current {
                continue;
            }
            if let Some(old) = entry.handle.take() {
                let remove = registration(old.file.as_raw_fd(), index, EvFlags::EV_DELETE);
                let _ = queue.kevent(&[remove], &mut [], None);
            }
            let Some(id) = current else { continue };
            let handle = inputs
                .resident(path)
                .map(|(handle, _)| handle)
                .or_else(|| SourceHandle::open(path).map(Arc::new));
            let Some(handle) = handle.filter(|h| h.identity == id) else {
                continue;
            };
            let add = registration(
                handle.file.as_raw_fd(),
                index,
                EvFlags::EV_ADD | EvFlags::EV_CLEAR,
            );
            if queue.kevent(&[add], &mut [], None).is_err() {
                self.disable();
                return;
            }
            entry.handle = Some(handle);
        }
    }

    pub(crate) fn receive(
        &mut self,
        inputs: &Inputs,
        timeout: Duration,
    ) -> (&'static str, Option<PathBuf>, Instant) {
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
        self.refresh(inputs);
        (wakeup, hint, detected)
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
        if cache.get(path).is_none_or(|entry| entry.identity != current) {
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
            cache.insert(path.to_owned(), Directory { stream, identity: current });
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
