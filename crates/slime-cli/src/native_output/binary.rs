//! A rename to binary-pending commits a binary and its auxiliary files.
//! The source slots disappear in order. A later publisher verifies both
//! the installed prefix and the pending suffix before continuing.
use super::regular;
use crate::commands::json_escape;
use slime_lsp::json::parse_json;
use slime_pkg::{sha256_hex, sha256_reader};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};

const PENDING: &str = "binary-pending";
const PLAN: &str = "plan-v1";

fn invalid() -> io::Error {
    io::Error::other("invalid binary publication journal")
}

pub(super) fn fingerprint(path: &Path) -> io::Result<String> {
    if !regular(path)? {
        return Ok("-".into());
    }
    let file = File::open(path)?;
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        file.metadata()?.permissions().mode() & 0o7777
    };
    #[cfg(not(unix))]
    let mode = 0;
    let (_, hash) = sha256_reader(file)?;
    Ok(format!("{mode}:{hash}"))
}

// Only dSYM bundles have nested paths. Never follow a substituted directory
// symlink, even when the destination leaf does not yet exist.
fn destination(root: &Path, name: &str) -> io::Result<PathBuf> {
    let path = Path::new(name);
    let mut parts = path.components();
    let Some(Component::Normal(first)) = parts.next() else {
        return Err(invalid());
    };
    if first == ".slime-native" || !parts.all(|p| matches!(p, Component::Normal(_))) {
        return Err(invalid());
    }
    let mut parent = root.to_owned();
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if !first.to_string_lossy().ends_with(".dSYM") {
            return Err(invalid());
        }
        for part in dir {
            parent.push(part);
            match parent.symlink_metadata() {
                Ok(meta) if meta.is_dir() => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                _ => return Err(invalid()),
            }
        }
    }
    let target = parent.join(path.file_name().ok_or_else(invalid)?);
    if target
        .strip_prefix(root)
        .map_err(io::Error::other)?
        .as_os_str()
        != name
    {
        return Err(invalid());
    }
    Ok(target)
}

fn finish(pending: &Path, moves: Vec<(PathBuf, PathBuf)>) -> io::Result<()> {
    for (source, target) in moves {
        fs::create_dir_all(target.parent().ok_or_else(invalid)?)?;
        fs::rename(source, target)?;
    }
    fs::remove_file(pending.join(PLAN))?;
    fs::remove_dir(pending)
}

pub(super) fn publish(
    root: &Path,
    stage: &Path,
    files: Vec<(PathBuf, PathBuf)>,
    lock: Option<&(PathBuf, slime_pkg::Lockfile)>,
) -> io::Result<()> {
    let ready = stage.join("ready");
    let pending = stage.parent().ok_or_else(invalid)?.join(PENDING);
    let mut entries = Vec::new();
    let mut changed = false;
    let mut seen = BTreeSet::new();
    for (source, target) in &files {
        let name = target
            .strip_prefix(root)
            .map_err(io::Error::other)?
            .to_str()
            .ok_or_else(invalid)?;
        if destination(root, name)? != *target || !seen.insert(target) {
            return Err(invalid());
        }
        let before = fingerprint(target)?;
        let after = fingerprint(source)?;
        if after == "-" {
            return Err(invalid());
        }
        changed |= before != after;
        entries.push(format!(r#"["{}","{before}","{after}"]"#, json_escape(name)));
    }
    // Compare the complete set, including permissions. An identical result
    // requires no journal and does not wake file watchers downstream.
    if !changed {
        if let Some((path, lock)) = lock {
            let writable = path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && !m.permissions().readonly());
            if !writable || fs::read_to_string(path).ok().as_ref() != Some(&lock.to_toml()) {
                lock.save(path).map_err(io::Error::other)?;
            }
        }
        return Ok(());
    }
    fs::create_dir(&ready)?;
    let mut moves = Vec::new();
    for (i, (source, target)) in files.into_iter().enumerate() {
        let slot = i.to_string();
        fs::rename(source, ready.join(&slot))?;
        moves.push((pending.join(slot), target));
    }
    let body = format!("[{}]", entries.join(","));
    let seal = sha256_hex(body.as_bytes());
    fs::write(ready.join(PLAN), format!("{seal}\n{body}"))?;
    if let Some((path, lock)) = lock {
        lock.save(path).map_err(io::Error::other)?;
    }
    fs::rename(ready, &pending)?;
    finish(&pending, moves)
}

pub(super) fn recover(root: &Path, work: &Path) -> io::Result<()> {
    let pending = work.join(PENDING);
    match pending.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if meta.is_dir() => (),
        _ => return Err(invalid()),
    }
    let count = fs::read_dir(&pending)?.try_fold(0, |n, item| item.map(|_| n + 1))?;
    if count == 0 {
        return fs::remove_dir(pending);
    }
    let plan = pending.join(PLAN);
    if !regular(&plan)? {
        return Err(invalid());
    }
    let text = fs::read_to_string(plan)?;
    let (seal, body) = text.split_once('\n').ok_or_else(invalid)?;
    if seal != sha256_hex(body.as_bytes()) {
        return Err(invalid());
    }
    let json = parse_json(body).map_err(|_| invalid())?;
    let entries = json
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(invalid)?;
    let mut seen = BTreeSet::new();
    let mut moves = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        let [name, before, after] = entry.as_array().ok_or_else(invalid)? else {
            return Err(invalid());
        };
        let target = destination(root, name.as_str().ok_or_else(invalid)?)?;
        let after = after.as_str().filter(|s| *s != "-").ok_or_else(invalid)?;
        if !seen.insert(target.clone()) {
            return Err(invalid());
        }
        let source = pending.join(i.to_string());
        let installed = fingerprint(&target)?;
        if regular(&source)? {
            if before.as_str() != Some(&installed) || fingerprint(&source)? != after {
                return Err(io::Error::other(format!(
                    "changed pending output for {}",
                    target.display()
                )));
            }
            moves.push((source, target));
        } else if !moves.is_empty() || installed != after {
            return Err(io::Error::other(format!(
                "inconsistent installed output for {}",
                target.display()
            )));
        }
    }
    if count != moves.len() + 1 {
        return Err(invalid());
    }
    finish(&pending, moves)
}
