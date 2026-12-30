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
    hash_sources(pkg_root, bytes.as_deref(), false, None).map(|(digest, _, _)| digest)
}

/// Extra passive-install & foreign-input facts collected during package traversal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageSafetyScan {
    /// Sorted relative native input paths mapped to their lowercase hex SHA-256 digests.
    pub native_inputs: BTreeMap<String, String>,
    /// Sorted undeclared build scripts or install hooks found inside the package tree.
    pub install_actions: Vec<String>,
    /// Sorted symlink paths found inside the package tree.
    pub symlinks: Vec<String>,
}

const NATIVE_EXTS: &[&str] = &[
    "c", "cc", "cpp", "cxx", "h", "hpp", "hxx", "s", "asm", "o", "obj", "a", "lib", "so",
    "dylib", "dll", "wasm", "wat", "bc", "ll", "rlib",
];

const INSTALL_ACTION_FILES: &[&str] = &[
    "build.rs",
    "build.slime",
    "build.sh",
    "build.bash",
    "build.py",
    "build.js",
    "build.mjs",
    "build.cjs",
    "build.ts",
    "build.ps1",
    "build.bat",
    "build.cmd",
    "makefile",
    "gnumakefile",
    "cmakelists.txt",
    "configure",
    "install.sh",
    "install.py",
    "install.js",
    "preinstall",
    "preinstall.sh",
    "preinstall.py",
    "preinstall.js",
    "postinstall",
    "postinstall.sh",
    "postinstall.py",
    "postinstall.js",
    "prepare.sh",
    "setup.py",
    "setup.cfg",
    "pyproject.toml",
    "binding.gyp",
    "meson.build",
    "build.ninja",
    "rakefile",
    "justfile",
    "pre-install.sh",
    "post-install.sh",
    ".slime_hook",
    "hook.sh",
];

fn is_native_input(path: &Path) -> bool {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| NATIVE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
    {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    for marker in [".so.", ".dylib."] {
        if let Some((_, suffix)) = lower.split_once(marker) {
            if !suffix.is_empty()
                && suffix.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && !suffix.starts_with('.')
                && !suffix.ends_with('.')
            {
                return true;
            }
        }
    }
    false
}

fn is_install_action_name(name: &str) -> bool {
    INSTALL_ACTION_FILES.contains(&name.to_ascii_lowercase().as_str())
}

fn package_json_has_install_hook(path: &Path) -> bool {
    const HOOK_SCRIPTS: &[&str] = &[
        "preinstall",
        "pre_install",
        "pre-install",
        "install",
        "postinstall",
        "post_install",
        "post-install",
        "prepare",
        "prepublish",
        "prepublishonly",
        "prepack",
        "postpack",
    ];
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        // Fail closed on unreadable package.json (e.g. non-UTF-8 or permission denied).
        Err(_) => return true,
    };
    let Ok(crate::registry::JsonValue::Object(root)) = crate::registry::parse_json_value(&text)
    else {
        // Fail closed on unparseable package.json so obfuscated scripts cannot slip past.
        return true;
    };
    for (k, v) in root {
        if k.eq_ignore_ascii_case("scripts") {
            if let crate::registry::JsonValue::Object(scripts) = v {
                if scripts
                    .keys()
                    .any(|name| HOOK_SCRIPTS.contains(&name.to_ascii_lowercase().as_str()))
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Deterministic SHA-256 digest over a sorted map of relative native input paths to file digests.
pub fn native_inputs_digest(inputs: &BTreeMap<String, String>) -> Option<String> {
    if inputs.is_empty() {
        return None;
    }
    let mut hash = Sha256::new();
    for (rel, digest) in inputs {
        hash.update(rel.as_bytes());
        hash.update([0]);
        hash.update(digest.as_bytes());
        hash.update(*b"\n");
    }
    Some(digest_hex(hash.finalize().into()))
}

/// Scans `root` for native input files, build/install actions, and symlinks in one traversal.
pub fn scan_package_safety(root: &Path) -> Result<PackageSafetyScan, String> {
    let mut scan = PackageSafetyScan::default();
    let mut slime_ignored = Vec::new();
    walk_sources_inner(root, root, &mut slime_ignored, Some(&mut scan), &mut |_| {}, &mut |_| None)?;
    scan.install_actions.sort();
    scan.install_actions.dedup();
    scan.symlinks.sort();
    scan.symlinks.dedup();
    Ok(scan)
}

/// Collects sorted relative native input files and their SHA-256 digests under `root`.
pub fn collect_native_inputs(root: &Path) -> Result<BTreeMap<String, String>, String> {
    scan_package_safety(root).map(|scan| scan.native_inputs)
}

/// Finds build scripts and undeclared install action files inside `root`.
pub fn find_install_actions(root: &Path) -> Result<Vec<String>, String> {
    scan_package_safety(root).map(|scan| scan.install_actions)
}

/// Finds symlinks inside `root` (excluding `target`, `.git`, and `.slime`).
pub fn find_symlinks(root: &Path) -> Result<Vec<String>, String> {
    scan_package_safety(root).map(|scan| scan.symlinks)
}

pub(crate) fn hash_sources(
    root: &Path,
    manifest: Option<&[u8]>,
    snapshot: bool,
    overlay: Option<(&Path, &str)>,
) -> Result<(String, BTreeMap<PathBuf, String>, PackageSafetyScan), String> {
    let mut scan = PackageSafetyScan::default();
    let (digest, sources) = stream_package_with_scan(root, manifest, snapshot, Some(&mut scan), |path| {
        // Enumerate the same files as a disk build. Only the active buffer
        // supplies its bytes, to both the digest and the parser.
        if let Some((_, text)) = overlay.filter(|(active, _)| *active == path) {
            return Ok(std::borrow::Cow::Borrowed(text.as_bytes()));
        }
        fs::read(path).map(std::borrow::Cow::Owned)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))
    })?;
    scan.install_actions.sort();
    scan.install_actions.dedup();
    scan.symlinks.sort();
    scan.symlinks.dedup();
    Ok((digest, sources, scan))
}

/// Hash the on-disk package membership using bytes from a caller's source
/// snapshot. The caller must verify that the snapshot is still current.
pub fn hash_package_sources<'a>(
    root: &Path,
    manifest: Option<&[u8]>,
    read: impl FnMut(&Path) -> Result<std::borrow::Cow<'a, [u8]>, String>,
) -> Result<String, String> {
    stream_package_with_scan(root, manifest, false, None, read).map(|(digest, _)| digest)
}

fn stream_package_with_scan<'a>(
    root: &Path,
    manifest: Option<&[u8]>,
    snapshot: bool,
    scan: Option<&mut PackageSafetyScan>,
    mut read: impl FnMut(&Path) -> Result<std::borrow::Cow<'a, [u8]>, String>,
) -> Result<(String, BTreeMap<PathBuf, String>), String> {
    let mut files = Vec::new();
    walk_sources_inner(root, root, &mut files, scan, &mut |_| {}, &mut |_| None)?;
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
    walk_sources_inner(root, dir, out, None, visited, list)
}

fn scan_hidden_safety(root: &Path, dir: &Path, scan: &mut PackageSafetyScan) -> Result<(), String> {
    let rel_of = |path: &Path| -> Result<String, String> {
        Ok(path
            .strip_prefix(root)
            .map_err(|e| format!("strip prefix failed: {e}"))?
            .to_str()
            .ok_or_else(|| format!("non-UTF-8 path: {}", path.display()))?
            .replace('\\', "/"))
    };
    let rd = fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory {}: {e}", dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("dir entry error in {}: {e}", dir.display()))?;
        let file = entry.file_name();
        if file == ".git" || file == ".slime" || file == "target" {
            continue;
        }
        let path = dir.join(&file);
        let ft = entry
            .file_type()
            .map_err(|e| format!("cannot inspect {file:?}: {e}"))?;
        if ft.is_symlink() {
            scan.symlinks.push(rel_of(&path)?);
        } else if ft.is_dir() {
            scan_hidden_safety(root, &path, scan)?;
        } else if ft.is_file() {
            let name = file.to_string_lossy();
            if is_install_action_name(&name)
                || (name.eq_ignore_ascii_case("package.json")
                    && package_json_has_install_hook(&path))
            {
                scan.install_actions.push(rel_of(&path)?);
            }
            if is_native_input(&path) {
                let rel = rel_of(&path)?;
                let f = fs::File::open(&path)
                    .map_err(|e| format!("failed to read native input {}: {e}", path.display()))?;
                let (_, digest) = sha256_reader(f)
                    .map_err(|e| format!("failed to hash native input {}: {e}", path.display()))?;
                scan.native_inputs.insert(rel, digest);
            }
        } else {
            scan.symlinks.push(rel_of(&path)?);
        }
    }
    Ok(())
}

fn walk_sources_inner(
    root: &Path,
    dir: &Path,
    out: &mut Vec<String>,
    mut scan: Option<&mut PackageSafetyScan>,
    visited: &mut impl FnMut(&Path),
    list: &mut impl FnMut(&Path) -> Option<Vec<(std::ffi::OsString, SourceKind)>>,
) -> Result<(), String> {
    let rel_of = |path: &Path| -> Result<String, String> {
        Ok(path
            .strip_prefix(root)
            .map_err(|e| format!("strip prefix failed: {e}"))?
            .to_str()
            .ok_or_else(|| format!("non-UTF-8 source path: {}", path.display()))?
            .replace('\\', "/"))
    };
    let entries = list(dir);
    let mut accept = |file: std::ffi::OsString,
                      kind: SourceKind,
                      scan: Option<&mut PackageSafetyScan>|
     -> Result<(), String> {
        let name = file.to_string_lossy();
        let path = dir.join(&file);
        if matches!(kind, SourceKind::Directory) {
            walk_sources_inner(root, &path, out, scan, visited, list)?;
            visited(&path);
        } else if path.extension().and_then(|e| e.to_str()) == Some("slime") {
            if !matches!(kind, SourceKind::File) {
                return Err(format!("source `{name}` must be a regular file"));
            }
            if cfg!(unix) && name.contains('\\') {
                return Err(format!("non-portable source name `{name}`"));
            }
            let rel = rel_of(&path)?;
            if let Some(s) = scan {
                if is_install_action_name(&name) {
                    s.install_actions.push(rel.clone());
                }
            }
            out.push(rel);
        } else if let Some(s) = scan {
            if !matches!(kind, SourceKind::File) {
                s.symlinks.push(rel_of(&path)?);
            } else {
                if is_install_action_name(&name)
                    || (name.eq_ignore_ascii_case("package.json")
                        && package_json_has_install_hook(&path))
                {
                    s.install_actions.push(rel_of(&path)?);
                }
                if is_native_input(&path) {
                    let rel = rel_of(&path)?;
                    let file = fs::File::open(&path)
                        .map_err(|e| format!("failed to read native input {}: {e}", path.display()))?;
                    let (_, digest) = sha256_reader(file)
                        .map_err(|e| format!("failed to hash native input {}: {e}", path.display()))?;
                    s.native_inputs.insert(rel, digest);
                }
            }
        }
        Ok(())
    };
    if let Some(entries) = entries {
        for (file, kind) in entries {
            if !ignored(&file) {
                accept(file, kind, scan.as_deref_mut())?;
            } else if let Some(s) = scan.as_deref_mut() {
                if file == ".slime_hook" {
                    s.install_actions.push(rel_of(&dir.join(&file))?);
                }
            }
        }
    } else {
        let rd = fs::read_dir(dir)
            .map_err(|e| format!("failed to read directory {}: {e}", dir.display()))?;
        for entry in rd {
            let entry = entry.map_err(|e| format!("dir entry error in {}: {e}", dir.display()))?;
            let file = entry.file_name();
            if ignored(&file) {
                if let Some(s) = scan.as_deref_mut() {
                    if file == ".slime_hook" {
                        s.install_actions.push(rel_of(&dir.join(&file))?);
                    } else if file != "target" && file != ".git" && file != ".slime" {
                        let hidden_path = dir.join(&file);
                        if let Ok(ft) = entry.file_type() {
                            if ft.is_symlink() {
                                s.symlinks.push(rel_of(&hidden_path)?);
                            } else if ft.is_dir() {
                                scan_hidden_safety(root, &hidden_path, s)?;
                            } else if ft.is_file() {
                                let name = file.to_string_lossy();
                                if is_install_action_name(&name)
                                    || (name.eq_ignore_ascii_case("package.json")
                                        && package_json_has_install_hook(&hidden_path))
                                {
                                    s.install_actions.push(rel_of(&hidden_path)?);
                                }
                                if is_native_input(&hidden_path) {
                                    let rel = rel_of(&hidden_path)?;
                                    let f = fs::File::open(&hidden_path).map_err(|e| {
                                        format!(
                                            "failed to read native input {}: {e}",
                                            hidden_path.display()
                                        )
                                    })?;
                                    let (_, digest) = sha256_reader(f).map_err(|e| {
                                        format!(
                                            "failed to hash native input {}: {e}",
                                            hidden_path.display()
                                        )
                                    })?;
                                    s.native_inputs.insert(rel, digest);
                                }
                            }
                        }
                    }
                }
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
            accept(file, kind, scan.as_deref_mut())?;
        }
    }
    Ok(())
}
