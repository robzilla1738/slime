//! Read disjoint ranges of one open executable. All offsets and subtree
//! merges use BLAKE3's tree API so existing verdicts keep the same identity.
use blake3::hazmat::{self, HasherExt, Mode};
use std::fs::File;
use std::io;

fn part(file: &File, start: u64, end: u64) -> io::Result<hazmat::ChainingValue> {
    let mut hash = blake3::Hasher::new();
    hash.set_input_offset(start);
    let mut buffer = vec![0; 256 * 1024];
    let mut offset = start;
    while offset < end {
        let len = (end - offset).min(buffer.len() as u64) as usize;
        #[cfg(unix)]
        std::os::unix::fs::FileExt::read_exact_at(file, &mut buffer[..len], offset)?;
        #[cfg(windows)]
        let len = match std::os::windows::fs::FileExt::seek_read(file, &mut buffer[..len], offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        hash.update(&buffer[..len]);
        offset += len as u64;
    }
    Ok(hash.finalize_non_root())
}

pub(super) fn parallel_prefix(file: &File, size: u64) -> io::Result<blake3::Hash> {
    // A nonempty right subtree follows the largest power of two strictly
    // below size. Split the left subtree into two equally sized subtrees
    // to keep the workload bounded even when the right side is one byte.
    assert!(size > 2 * blake3::CHUNK_LEN as u64);
    let left = hazmat::left_subtree_len(size);
    let mid = left / 2;
    std::thread::scope(|scope| {
        let prefix = std::thread::Builder::new().spawn_scoped(scope, || part(file, 0, mid))?;
        let suffix = std::thread::Builder::new().spawn_scoped(scope, || part(file, left, size))?;
        let middle = part(file, mid, left)?;
        let a = prefix
            .join()
            .map_err(|_| io::Error::other("digest worker failed"))??;
        let b = suffix
            .join()
            .map_err(|_| io::Error::other("digest worker failed"))??;
        let prefix = hazmat::merge_subtrees_non_root(&a, &middle, Mode::Hash);
        Ok(hazmat::merge_subtrees_root(&prefix, &b, Mode::Hash))
    })
}
