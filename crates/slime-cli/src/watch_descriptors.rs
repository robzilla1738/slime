//! Optional local editor handoff for an independent check watcher.
//! The sender supplies no paths, hashes, bytes or verdicts. A descriptor
//! can only replace an open we would already perform for a tracked source.
use super::SourceHandle;
use rustix::fs::{access, fcntl_getfl, Access, OFlags};
use rustix::io::{fcntl_setfd, FdFlags};
use rustix::net::{
    getsockname, recvmsg, sockopt, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage,
    RecvFlags, ReturnFlags, SocketType,
};
use std::fs::File;
use std::io::{stdin, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::Path;
use std::sync::Arc;

pub(super) fn enabled() -> bool {
    std::env::var_os("SLIME_WATCH_DESCRIPTORS").as_deref() == Some("1".as_ref())
        && sockopt::socket_type(stdin()) == Ok(SocketType::DGRAM)
        && getsockname(stdin()).is_ok_and(|addr| addr.address_family() == AddressFamily::UNIX)
}

pub(super) fn drain() -> Vec<Arc<SourceHandle>> {
    // Leave space for the fallback path even when multiple saves coalesce.
    const MAX_OFFERS: usize = 8;
    let mut handles = Vec::new();
    for _ in 0..MAX_OFFERS {
        let mut tag = [0u8; 1];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let Ok(msg) = recvmsg(
            stdin(),
            &mut [IoSliceMut::new(&mut tag)],
            &mut control,
            RecvFlags::DONTWAIT,
        ) else {
            break;
        };
        if msg.bytes != 1
            || tag != *b"S"
            || msg
                .flags
                .intersects(ReturnFlags::CTRUNC | ReturnFlags::TRUNC)
        {
            continue;
        }
        let mut messages = control.drain();
        let Some(RecvAncillaryMessage::ScmRights(mut rights)) = messages.next() else {
            continue;
        };
        let Some(fd) = rights.next() else { continue };
        if rights.next().is_some()
            || messages.next().is_some()
            || fcntl_setfd(&fd, FdFlags::CLOEXEC).is_err()
        {
            continue;
        }
        let file = File::from(fd);
        let Ok(meta) = file.metadata() else { continue };
        if !meta.is_file()
            || meta.nlink() != 1
            || !fcntl_getfl(&file).is_ok_and(|f| !f.contains(OFlags::WRONLY))
        {
            continue;
        }
        handles.push(Arc::new(SourceHandle {
            file,
            identity: (meta.dev(), meta.ino()),
        }));
    }
    handles
}

pub(super) fn matching(
    offers: &[Arc<SourceHandle>],
    path: &Path,
    id: (u64, u64),
) -> Option<Arc<SourceHandle>> {
    let handle = offers.iter().find(|h| h.identity == id)?;
    let entry = path.symlink_metadata().ok()?;
    if !entry.is_file() || entry.nlink() != 1 || (entry.dev(), entry.ino()) != id {
        return None;
    }
    access(path, Access::READ_OK).ok()?;
    // Reject event-only or otherwise unreadable handles. Never change the
    // editor's file offset. Normal full reads and post-read checks follow.
    handle.file.read_at(&mut [0u8; 1], 0).ok()?;
    Some(Arc::clone(handle))
}
