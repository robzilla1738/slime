//! Narrow explicit capability grants for `Fs` and `Net` providers.
//!
//! Ambient OS I/O is **denied by default**: callers must explicitly construct a
//! rooted [`FsGrant::Rooted`] directory grant or an allow-listed [`NetGrant::Allowed`]
//! bind/connect address grant. Path traversal (`..`) and symlink escapes outside
//! the root fail with [`IoErrorKind::PathEscape`].

use std::path::{Component, Path, PathBuf};

use crate::{IoError, IoErrorKind, IoResult, SocketAddr};

/// Explicit filesystem capability grant (ambient access is denied by default).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FsGrant {
    /// Denies every filesystem operation with [`IoErrorKind::PermissionDenied`].
    #[default]
    Denied,
    /// Restricts every operation to stay strictly inside `root` (no `..` or symlink escape).
    Rooted {
        /// Root directory path (virtual root such as `"/"` for `MemFs`, real directory for `RootedOsFs`).
        root: PathBuf,
        /// When `true`, rejects mutating operations (`write`, `create`, `rename`, `remove`, `mkdir_all`).
        readonly: bool,
        /// Maximum file size permitted on writes (`0` = unlimited).
        max_file_bytes: usize,
        /// Maximum concurrently open file handles.
        max_open_handles: usize,
    },
}

impl FsGrant {
    /// Creates a read-write rooted grant with sensible default caps (`64` open handles, `16 MiB` file cap).
    pub fn rooted_rw(root: impl Into<PathBuf>) -> Self {
        Self::Rooted {
            root: root.into(),
            readonly: false,
            max_file_bytes: 16 * 1024 * 1024,
            max_open_handles: 64,
        }
    }

    /// Creates a read-only rooted grant.
    pub fn rooted_ro(root: impl Into<PathBuf>) -> Self {
        Self::Rooted {
            root: root.into(),
            readonly: true,
            max_file_bytes: 0,
            max_open_handles: 64,
        }
    }
}

/// Validates a relative path strictly inside a logical root, rejecting empty/NUL,
/// absolute escapes, and any `..` traversal. Returns normalized forward-slash components.
pub fn validate_rooted_relative(raw: &str) -> IoResult<Vec<String>> {
    if raw.is_empty() {
        return Err(IoError::new(IoErrorKind::InvalidInput, "empty path"));
    }
    if raw.bytes().any(|b| b == 0) {
        return Err(IoError::new(
            IoErrorKind::InvalidInput,
            "path contains NUL byte",
        ));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(IoError::new(
            IoErrorKind::PathEscape,
            format!("absolute path rejected by rooted grant: {raw}"),
        ));
    }
    let mut parts: Vec<String> = Vec::new();
    for seg in raw.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                return Err(IoError::new(
                    IoErrorKind::PathEscape,
                    format!("parent traversal '..' rejected by rooted grant: {raw}"),
                ));
            }
            s => parts.push(s.to_owned()),
        }
    }
    Ok(parts)
}

/// Validates a POSIX relative path against an OS `canonical_root` directory, checking
/// that no existing component or final entry escapes `canonical_root` via symlink.
/// Returns the resolved absolute path inside `canonical_root`.
pub fn resolve_os_rooted_path(canonical_root: &Path, raw: &str) -> IoResult<PathBuf> {
    let parts = validate_rooted_relative(raw)?;
    let mut cur = canonical_root.to_path_buf();
    for (idx, seg) in parts.iter().enumerate() {
        let next = cur.join(seg);
        match std::fs::symlink_metadata(&next) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = std::fs::read_link(&next).map_err(|e| {
                    IoError::new(IoErrorKind::Io, format!("read_link failed: {e}"))
                })?;
                let resolved = if let Ok(canon) = std::fs::canonicalize(&next) {
                    canon
                } else if target.is_absolute() {
                    normalize_lexical(&target)
                } else {
                    normalize_lexical(&cur.join(&target))
                };
                if !resolved.starts_with(canonical_root) {
                    return Err(IoError::new(
                        IoErrorKind::PathEscape,
                        format!("symlink escape rejected: {raw}"),
                    ));
                }
                if idx + 1 < parts.len() {
                    cur = resolved;
                } else {
                    return Err(IoError::new(
                        IoErrorKind::PathEscape,
                        format!("refusing direct symlink access: {raw}"),
                    ));
                }
            }
            Ok(_) => {
                cur = next;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                cur = next;
            }
            Err(e) => {
                let kind = match e.kind() {
                    std::io::ErrorKind::PermissionDenied => IoErrorKind::PermissionDenied,
                    _ => IoErrorKind::Io,
                };
                return Err(IoError::new(kind, e.to_string()));
            }
        }
    }
    if !cur.starts_with(canonical_root) {
        return Err(IoError::new(
            IoErrorKind::PathEscape,
            format!("resolved path escapes root: {raw}"),
        ));
    }
    Ok(cur)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Explicit network capability grant (ambient OS networking is denied by default).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetGrant {
    /// Allowed bind addresses (`port == 0` allows any port on that IP).
    pub bind_addrs: Vec<SocketAddr>,
    /// Allowed connect addresses (`port == 0` allows any port on that IP).
    pub connect_addrs: Vec<SocketAddr>,
    /// Maximum concurrent open listeners + streams.
    pub max_connections: usize,
    /// Whether DNS resolution is permitted.
    pub allow_dns: bool,
}

impl Default for NetGrant {
    fn default() -> Self {
        Self::denied()
    }
}

impl NetGrant {
    /// Denies all bind, connect, and DNS operations.
    pub fn denied() -> Self {
        Self {
            bind_addrs: Vec::new(),
            connect_addrs: Vec::new(),
            max_connections: 0,
            allow_dns: false,
        }
    }

    /// Permits loopback (`127.0.0.1`) bind/connect on any port up to `max_connections`
    /// with DNS resolution disabled by default.
    pub fn loopback(max_connections: usize) -> Self {
        Self {
            bind_addrs: vec![SocketAddr::loopback(0)],
            connect_addrs: vec![SocketAddr::loopback(0)],
            max_connections,
            allow_dns: false,
        }
    }

    /// Permits loopback (`127.0.0.1`) bind/connect with explicit DNS resolution enabled.
    pub fn loopback_with_dns(max_connections: usize) -> Self {
        Self {
            allow_dns: true,
            ..Self::loopback(max_connections)
        }
    }

    /// Returns `Ok(())` if binding `addr` is granted.
    pub fn check_bind(&self, addr: SocketAddr) -> IoResult<()> {
        if self.bind_addrs.iter().any(|g| addr_matches(*g, addr)) {
            Ok(())
        } else {
            Err(IoError::new(
                IoErrorKind::PermissionDenied,
                format!(
                    "Net bind denied for {}.{}.{}.{}:{}",
                    addr.ip[0], addr.ip[1], addr.ip[2], addr.ip[3], addr.port
                ),
            ))
        }
    }

    /// Returns `Ok(())` if connecting to `addr` is granted.
    pub fn check_connect(&self, addr: SocketAddr) -> IoResult<()> {
        if self.connect_addrs.iter().any(|g| addr_matches(*g, addr)) {
            Ok(())
        } else {
            Err(IoError::new(
                IoErrorKind::PermissionDenied,
                format!(
                    "Net connect denied for {}.{}.{}.{}:{}",
                    addr.ip[0], addr.ip[1], addr.ip[2], addr.ip[3], addr.port
                ),
            ))
        }
    }
}

fn addr_matches(grant: SocketAddr, target: SocketAddr) -> bool {
    grant.ip == target.ip && (grant.port == 0 || grant.port == target.port)
}
