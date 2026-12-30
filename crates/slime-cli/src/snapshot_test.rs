//! Content-hashed deterministic snapshot store for test output verification.
//!
//! Snapshots are never overwritten automatically; callers must pass
//! [`SnapshotMode::Update`] explicitly. Names reject path traversal and
//! symlinks are refused on Unix.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Controls whether mismatched or missing snapshots fail or update in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum SnapshotMode {
    Check,
    Update,
}

/// Outcome of verifying one named snapshot value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SnapshotOutcome {
    Matched,
    Updated,
    Missing { path: PathBuf },
    Mismatch { path: PathBuf, diff: String },
}

/// Safe directory-backed snapshot store with BLAKE3 integrity verification.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct SnapshotStore {
    root: PathBuf,
}

impl SnapshotStore {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path_for(&self, name: &str) -> Result<PathBuf, String> {
        if name.is_empty()
            || name.contains("..")
            || name.contains('/')
            || name.contains('\\')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            return Err(format!("invalid snapshot name `{name}`"));
        }
        Ok(self.root.join(format!("{name}.snap")))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn verify(
        &self,
        name: &str,
        actual: &str,
        mode: SnapshotMode,
    ) -> Result<SnapshotOutcome, String> {
        let path = self.path_for(name)?;
        if path.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(format!("refusing symlinked snapshot `{}`", path.display()));
        }
        let encoded = encode_snapshot(actual);
        match mode {
            SnapshotMode::Update => {
                fs::create_dir_all(&self.root)
                    .map_err(|e| format!("create snapshot dir `{}`: {e}", self.root.display()))?;
                fs::write(&path, encoded)
                    .map_err(|e| format!("write snapshot `{}`: {e}", path.display()))?;
                Ok(SnapshotOutcome::Updated)
            }
            SnapshotMode::Check => {
                if !path.exists() {
                    return Ok(SnapshotOutcome::Missing { path });
                }
                let expected = read_snapshot(&path)?;
                if expected == actual {
                    Ok(SnapshotOutcome::Matched)
                } else {
                    Ok(SnapshotOutcome::Mismatch {
                        path,
                        diff: format_line_diff(&expected, actual),
                    })
                }
            }
        }
    }
}

fn encode_snapshot(content: &str) -> String {
    let hash = blake3::hash(content.as_bytes());
    format!("slime-snap-v1 {hash}\n{content}")
}

fn read_snapshot(path: &Path) -> Result<String, String> {
    let mut opts = File::options();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let mut file = opts
        .open(path)
        .map_err(|e| format!("open snapshot `{}`: {e}", path.display()))?;
    let mut raw = String::new();
    file.read_to_string(&mut raw)
        .map_err(|e| format!("read snapshot `{}`: {e}", path.display()))?;
    let (header, body) = raw
        .split_once('\n')
        .ok_or_else(|| format!("corrupt snapshot header in `{}`", path.display()))?;
    let Some(expected_hash) = header.strip_prefix("slime-snap-v1 ") else {
        return Err(format!("invalid snapshot version in `{}`", path.display()));
    };
    let actual_hash = blake3::hash(body.as_bytes()).to_string();
    if expected_hash != actual_hash {
        return Err(format!("snapshot digest mismatch in `{}`", path.display()));
    }
    Ok(body.to_owned())
}

fn format_line_diff(expected: &str, actual: &str) -> String {
    let mut out = String::new();
    let exp_lines: Vec<&str> = expected.lines().collect();
    let act_lines: Vec<&str> = actual.lines().collect();
    let max_len = exp_lines.len().max(act_lines.len());
    for i in 0..max_len {
        let e = exp_lines.get(i).copied();
        let a = act_lines.get(i).copied();
        if e != a {
            if let Some(line) = e {
                out.push_str(&format!("-{}: {line}\n", i + 1));
            }
            if let Some(line) = a {
                out.push_str(&format!("+{}: {line}\n", i + 1));
            }
        }
    }
    if expected.ends_with('\n') != actual.ends_with('\n') {
        out.push_str(&format!(
            "\\ trailing newline differs (expected={}, actual={})\n",
            expected.ends_with('\n'),
            actual.ends_with('\n')
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_check_update_tamper_and_traversal_guards() {
        let dir = std::env::temp_dir().join(format!("slime_snap_b04_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = SnapshotStore::new(&dir);
        assert!(matches!(
            store.verify("greeting", "hello\nworld", SnapshotMode::Check),
            Ok(SnapshotOutcome::Missing { .. })
        ));
        assert_eq!(
            store.verify("greeting", "hello\nworld", SnapshotMode::Update),
            Ok(SnapshotOutcome::Updated)
        );
        assert_eq!(
            store.verify("greeting", "hello\nworld", SnapshotMode::Check),
            Ok(SnapshotOutcome::Matched)
        );
        match store.verify("greeting", "hello\nslime", SnapshotMode::Check) {
            Ok(SnapshotOutcome::Mismatch { diff, .. }) => {
                assert!(diff.contains("-2: world") && diff.contains("+2: slime"), "{diff}");
            }
            other => panic!("expected mismatch, got {other:?}"),
        }
        match store.verify("greeting", "hello\nworld\n", SnapshotMode::Check) {
            Ok(SnapshotOutcome::Mismatch { diff, .. }) => {
                assert!(diff.contains("trailing newline differs"), "{diff}");
            }
            other => panic!("expected trailing-newline mismatch, got {other:?}"),
        }
        assert!(store.verify("../escape", "x", SnapshotMode::Update).is_err());
        let snap_path = dir.join("greeting.snap");
        fs::write(&snap_path, "slime-snap-v1 0000\ntampered").expect("tamper");
        assert!(store.verify("greeting", "tampered", SnapshotMode::Check).is_err());
        #[cfg(unix)]
        {
            let target = dir.join("outside.txt");
            let link = dir.join("sym.snap");
            fs::write(&target, encode_snapshot("secret")).expect("target");
            std::os::unix::fs::symlink(&target, &link).expect("symlink");
            assert!(store.verify("sym", "secret", SnapshotMode::Check).is_err());
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
