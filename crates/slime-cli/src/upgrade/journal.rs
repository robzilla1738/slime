//! Reversible, byte-exact edits. Keep a durable undo record before the first
//! replacement. Recovery is idempotent if interrupted between replacements.
use super::{Ordering, TEMP_SEQ};
use slime_pkg::sha256_hex;
use slime_replay::mini_json::{parse, Json};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

#[derive(PartialEq, Eq)]
pub(super) struct Edit {
    pub path: PathBuf,
    pub before: String,
    pub after: String,
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn check_path(root: &Path, path: &Path) -> Result<(), String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| "edit outside consumer")?;
    if !relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
        || !(relative == Path::new("slime.toml")
            || relative == Path::new("slime.lock")
            || path.extension().is_some_and(|e| e == "slime"))
        || path.canonicalize().ok().as_deref() != Some(path)
        || !path.is_file()
    {
        return Err(format!("unsafe upgrade edit {}", path.display()));
    }
    Ok(())
}

fn write_new(path: &Path, contents: &str) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()
}

fn replace(root: &Path, edit: &Edit, reverse: bool) -> Result<(), String> {
    let (expected, new) = if reverse {
        (&edit.after, &edit.before)
    } else {
        (&edit.before, &edit.after)
    };
    let path = &edit.path;
    check_path(root, path)?;
    let current = read(path)?;
    if reverse && &current == new {
        return Ok(());
    }
    if &current != expected {
        return Err(format!("stale upgrade edit {}", path.display()));
    }
    let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_file_name(format!(".upgrade-{}-{id}.tmp", std::process::id()));
    write_new(&temp, new).map_err(|e| e.to_string())?;
    let commit = || -> io::Result<()> {
        fs::set_permissions(&temp, fs::metadata(path)?.permissions())?;
        if &fs::read_to_string(path)? != expected {
            return Err(io::Error::other("source changed while staging"));
        }
        fs::rename(&temp, path)
    };
    if let Err(e) = commit() {
        let _ = fs::remove_file(temp);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
}

fn journal_path(root: &Path, id: &str) -> PathBuf {
    root.join(format!(".slime-upgrade-{id}.json"))
}

pub(super) fn apply(
    root: &Path,
    edits: &[Edit],
    verify: impl FnOnce() -> Result<(), String>,
) -> Result<String, String> {
    let mut entries = Vec::new();
    for e in edits {
        check_path(root, &e.path)?;
        if read(&e.path)? != e.before {
            return Err(format!("stale upgrade edit {}", e.path.display()));
        }
        let rel = e.path.strip_prefix(root).map_err(|_| "invalid edit")?;
        entries.push(Json::obj([
            (
                "path",
                Json::s(rel.to_str().ok_or("expected a UTF-8 path")?),
            ),
            ("before", Json::s(&e.before)),
            ("after", Json::s(&e.after)),
        ]));
    }
    let contents = Json::Arr(entries).to_compact();
    let id = sha256_hex(contents.as_bytes());
    let journal = journal_path(root, &id);
    match write_new(&journal, &contents) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && read(&journal)? == contents => {}
        Err(e) => return Err(format!("cannot save undo record: {e}")),
    }
    let mut applied = 0;
    let result = edits
        .iter()
        .try_for_each(|e| {
            replace(root, e, false)?;
            applied += 1;
            Ok(())
        })
        .and_then(|()| verify());
    if let Err(error) = result {
        for e in edits[..applied].iter().rev() {
            replace(root, e, true).map_err(|e| {
                format!("{error}; rollback failed ({e}), recover with --restore {id}")
            })?;
        }
        return Err(error);
    }
    Ok(id)
}

pub(super) fn restore(root: &Path, id: &str, json: bool) -> Result<i32, String> {
    if id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("expected an undo digest after --restore".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let contents = read(&journal_path(&root, id))?;
    if sha256_hex(contents.as_bytes()) != id {
        return Err("undo record changed".into());
    }
    let data = parse(&contents)?;
    let mut edits = vec![];
    for entry in data.as_arr().ok_or("invalid undo record")? {
        let field = |key| {
            entry
                .get(key)
                .and_then(Json::as_str)
                .ok_or("invalid undo edit")
        };
        let path = root.join(field("path")?);
        check_path(&root, &path)?;
        let before = field("before")?.to_owned();
        let after = field("after")?.to_owned();
        let current = read(&path)?;
        if current != before && current != after {
            return Err(format!("refusing to overwrite modified {}", path.display()));
        }
        edits.push(Edit {
            path,
            before,
            after,
        });
    }
    for e in edits.iter().rev() {
        replace(&root, e, true)?;
    }
    if json {
        println!(
            "{}",
            Json::obj([("schema_version", Json::Uint(1)), ("restored", Json::s(id))]).to_compact()
        );
    } else {
        println!("Restored {} files", edits.len());
    }
    Ok(0)
}
