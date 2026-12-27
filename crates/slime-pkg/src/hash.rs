//! SHA-256 content hashing for deterministic `slime.lock` digests.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// Computes the SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Computes the lowercase hex SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    digest_hex(sha256(data))
}

/// Stream a file or reader into the same lowercase SHA-256 representation.
pub fn sha256_reader(mut reader: impl std::io::Read) -> std::io::Result<(u64, String)> {
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut buffer = [0; 16384];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                hash.update(&buffer[..n]);
                bytes += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok((bytes, digest_hex(hash.finalize().into())))
}

fn digest_hex(digest: [u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in digest {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Computes a deterministic SHA-256 content hash over `slime.toml` and all sorted `.slime`
/// files beneath `pkg_root`.
pub fn hash_package_dir(pkg_root: &Path) -> Result<String, String> {
    let manifest = pkg_root.join("slime.toml");
    let bytes = if manifest.is_file() {
        Some(fs::read(&manifest).map_err(|e| format!("failed to read {}: {e}", manifest.display()))?)
    } else {
        None
    };
    hash_sources(pkg_root, bytes.as_deref(), false, None).map(|(digest, _)| digest)
}

pub(crate) fn hash_sources(
    root: &Path,
    manifest: Option<&[u8]>,
    snapshot: bool,
    overlay: Option<(&Path, &str)>,
) -> Result<(String, BTreeMap<PathBuf, String>), String> {
    stream_package(root, manifest, snapshot, |path| {
        // Enumerate the same files as a disk build. Only the active buffer
        // supplies its bytes, to both the digest and the parser.
        if let Some((_, text)) = overlay.filter(|(active, _)| *active == path) {
            return Ok(std::borrow::Cow::Borrowed(text.as_bytes()));
        }
        fs::read(path).map(std::borrow::Cow::Owned)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))
    })
}

/// Hash the on-disk package membership using bytes from a caller's source
/// snapshot. The caller must verify that the snapshot is still current.
pub fn hash_package_sources<'a>(
    root: &Path,
    manifest: Option<&[u8]>,
    read: impl FnMut(&Path) -> Result<std::borrow::Cow<'a, [u8]>, String>,
) -> Result<String, String> {
    stream_package(root, manifest, false, read).map(|(digest, _)| digest)
}

fn stream_package<'a>(
    root: &Path,
    manifest: Option<&[u8]>,
    snapshot: bool,
    mut read: impl FnMut(&Path) -> Result<std::borrow::Cow<'a, [u8]>, String>,
) -> Result<(String, BTreeMap<PathBuf, String>), String> {
    let mut files = Vec::new();
    collect_slime_files(root, root, &mut files)?;
    files.sort();

    // Preserve the canonical lockfile byte stream without constructing a
    // second package-sized buffer. File lengths are big-endian byte counts.
    let mut hash = Sha256::new();
    let mut append = |name: &str, bytes: &[u8]| {
        hash.update(name.as_bytes());
        hash.update([0]);
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
        hash.update([0]);
    };
    if let Some(bytes) = manifest {
        append("slime.toml", bytes);
    }
    let mut sources = BTreeMap::new();
    for rel in files {
        let full = root.join(&rel);
        let bytes = read(&full)?;
        append(&rel, &bytes);
        if snapshot {
            sources.insert(full, String::from_utf8(bytes.into_owned())
                .map_err(|e| format!("invalid UTF-8 in `{rel}`: {e}"))?);
        }
    }
    Ok((digest_hex(hash.finalize().into()), sources))
}

pub(crate) fn collect_slime_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    walk_sources(root, dir, out, &mut |_| {}, &mut |_| None)
}

/// Directory-entry classifications used by package source discovery.
/// A symlink is always Other, even when its target is a regular file.
pub enum SourceKind {
    /// Recurse into this directory.
    Directory,
    /// Readable as a regular file.
    File,
    /// Symlink or another non-regular entry.
    Other,
}

fn ignored(name: &std::ffi::OsStr) -> bool {
    name == "target" || name.as_encoded_bytes().starts_with(b".")
}

pub(crate) fn walk_sources(
    root: &Path,
    dir: &Path,
    out: &mut Vec<String>,
    visited: &mut impl FnMut(&Path),
    list: &mut impl FnMut(&Path) -> Option<Vec<(std::ffi::OsString, SourceKind)>>,
) -> Result<(), String> {
    let entries = list(dir);
    let mut accept = |file: std::ffi::OsString, kind: SourceKind| -> Result<(), String> {
        let name = file.to_string_lossy();
        let path = dir.join(&file);
        if matches!(kind, SourceKind::Directory) {
            walk_sources(root, &path, out, visited, list)?;
            visited(&path);
        } else if path.extension().and_then(|e| e.to_str()) == Some("slime") {
            if !matches!(kind, SourceKind::File) {
                return Err(format!("source `{name}` must be a regular file"));
            }
            if cfg!(unix) && name.contains('\\') {
                return Err(format!("non-portable source name `{name}`"));
            }
            let rel = path
                .strip_prefix(root)
                .map_err(|e| format!("strip prefix failed: {e}"))?
                .to_str().ok_or_else(|| format!("non-UTF-8 source path: {}", path.display()))?
                .replace('\\', "/");
            out.push(rel);
        }
        Ok(())
    };
    if let Some(entries) = entries {
        for (file, kind) in entries {
            if !ignored(&file) {
                accept(file, kind)?;
            }
        }
    } else {
        let rd = fs::read_dir(dir)
            .map_err(|e| format!("failed to read directory {}: {e}", dir.display()))?;
        for entry in rd {
            let entry = entry.map_err(|e| format!("dir entry error in {}: {e}", dir.display()))?;
            let file = entry.file_name();
            if ignored(&file) {
                continue;
            }
            let kind = entry.file_type().map_err(|e| format!("cannot inspect {file:?}: {e}"))?;
            let kind = if kind.is_dir() {
                SourceKind::Directory
            } else if kind.is_file() {
                SourceKind::File
            } else {
                SourceKind::Other
            };
            accept(file, kind)?;
        }
    }
    Ok(())
}
