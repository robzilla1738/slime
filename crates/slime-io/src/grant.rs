//! Narrow explicit capability grants for `Fs` and `Net` providers.
//!
//! Ambient OS I/O is **denied by default**: callers must explicitly construct a
//! rooted [`FsGrant::Rooted`] directory grant or an allow-listed [`NetGrant::Allowed`]
//! bind/connect address grant. Path traversal (`..`) and symlink escapes outside
//! the root fail with [`IoErrorKind::PathEscape`].

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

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

    /// Monotonically narrows this grant to a subdirectory and/or stricter read-only mode.
    ///
    /// Rejects widening (`Denied` -> `Rooted`, `readonly: true -> false`), absolute paths,
    /// `..` traversal, and symlink escapes outside the parent root.
    pub fn narrow(&self, sub_path: &str, readonly: bool) -> IoResult<Self> {
        let (max_bytes, max_handles) = match self {
            Self::Denied => {
                return Err(IoError::new(
                    IoErrorKind::PermissionDenied,
                    "cannot narrow denied Fs grant",
                ));
            }
            Self::Rooted {
                max_file_bytes,
                max_open_handles,
                ..
            } => (*max_file_bytes, *max_open_handles),
        };
        self.narrow_with_limits(sub_path, readonly, max_bytes, max_handles)
    }

    /// Monotonically narrows this grant with explicit byte and open-handle caps.
    pub fn narrow_with_limits(
        &self,
        sub_path: &str,
        readonly: bool,
        max_file_bytes: usize,
        max_open_handles: usize,
    ) -> IoResult<Self> {
        let Self::Rooted {
            root,
            readonly: parent_ro,
            max_file_bytes: parent_bytes,
            max_open_handles: parent_handles,
        } = self
        else {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "cannot narrow denied Fs grant",
            ));
        };
        if *parent_ro && !readonly {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "cannot widen read-only Fs grant to read-write",
            ));
        }
        if !readonly
            && *parent_bytes > 0
            && (max_file_bytes == 0 || max_file_bytes > *parent_bytes)
        {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "cannot raise max_file_bytes beyond parent Fs grant",
            ));
        }
        if max_open_handles > *parent_handles {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "cannot raise max_open_handles beyond parent Fs grant",
            ));
        }
        let next_root = if let Ok(canon_root) = std::fs::canonicalize(root) {
            if sub_path.is_empty() || sub_path == "." {
                canon_root
            } else {
                resolve_os_rooted_path(&canon_root, sub_path)?
            }
        } else {
            let parts = validate_rooted_relative(sub_path)?;
            let mut next = root.clone();
            for seg in parts {
                next.push(seg);
            }
            next
        };
        let effective_ro = *parent_ro || readonly;
        Ok(Self::Rooted {
            root: next_root,
            readonly: effective_ro,
            max_file_bytes: if effective_ro { 0 } else { max_file_bytes },
            max_open_handles,
        })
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

/// Host pattern inside an explicit [`NetGrant`] rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostPattern {
    /// Exact IPv4 or IPv6 address.
    Ip(IpAddr),
    /// Normalized lowercase ASCII DNS hostname (no trailing dot).
    Hostname(String),
}

/// Port constraint inside an explicit [`NetGrant`] rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortSpec {
    /// Any port (including ephemeral `0` on listen).
    Any,
    /// Single exact port (`1..=65535`).
    Exact(u16),
}

impl PortSpec {
    fn matches(self, port: u16) -> bool {
        match self {
            Self::Any => true,
            Self::Exact(p) => p == port,
        }
    }
}

/// One parsed listen or connect permission rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetRule {
    /// Allowed IP literal or normalized DNS hostname.
    pub host: HostPattern,
    /// Allowed port constraint.
    pub port: PortSpec,
}

impl NetRule {
    fn matches_ip(&self, target: std::net::SocketAddr) -> bool {
        matches!(self.host, HostPattern::Ip(ip) if ip == target.ip())
            && self.port.matches(target.port())
    }

    fn matches_host(&self, normalized_host: &str, port: u16) -> bool {
        matches!(&self.host, HostPattern::Hostname(h) if h == normalized_host)
            && self.port.matches(port)
    }
}

/// Explicit network capability grant (ambient OS networking is denied by default).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetGrant {
    /// Allowed IPv4 bind addresses (`port == 0` allows any port on that IP).
    pub bind_addrs: Vec<SocketAddr>,
    /// Allowed IPv4 connect addresses (`port == 0` allows any port on that IP).
    pub connect_addrs: Vec<SocketAddr>,
    /// Structured IPv4/IPv6 listen rules.
    pub listen_rules: Vec<NetRule>,
    /// Structured IPv4/IPv6/hostname connect rules.
    pub connect_rules: Vec<NetRule>,
    /// Maximum concurrent open listeners + streams.
    pub max_connections: usize,
    /// Whether DNS resolution is permitted (always scoped to granted hostnames).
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
            listen_rules: Vec::new(),
            connect_rules: Vec::new(),
            max_connections: 0,
            allow_dns: false,
        }
    }

    /// Permits loopback (`127.0.0.1` and `::1`) bind/connect on any port up to
    /// `max_connections` with DNS resolution disabled by default.
    pub fn loopback(max_connections: usize) -> Self {
        let v4_rule = NetRule {
            host: HostPattern::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            port: PortSpec::Any,
        };
        let v6_rule = NetRule {
            host: HostPattern::Ip(IpAddr::V6(Ipv6Addr::LOCALHOST)),
            port: PortSpec::Any,
        };
        Self {
            bind_addrs: vec![SocketAddr::loopback(0)],
            connect_addrs: vec![SocketAddr::loopback(0)],
            listen_rules: vec![v4_rule.clone(), v6_rule.clone()],
            connect_rules: vec![v4_rule, v6_rule],
            max_connections,
            allow_dns: false,
        }
    }

    /// Permits loopback (`127.0.0.1` and `::1`) bind/connect with explicit DNS enabled.
    pub fn loopback_with_dns(max_connections: usize) -> Self {
        Self {
            allow_dns: true,
            ..Self::loopback(max_connections)
        }
    }

    /// Parses a comma-separated grant specification (`loopback`, `127.0.0.1:PORT`,
    /// `listen:IP:PORT|*`, `connect:HOST_OR_IP:PORT|*`). Fails closed on any invalid item.
    pub fn parse(spec: &str, max_connections: usize) -> IoResult<Self> {
        if spec.is_empty() {
            return Err(IoError::new(
                IoErrorKind::InvalidInput,
                "empty `--grant-net` specification",
            ));
        }
        let mut grant = Self {
            max_connections,
            ..Self::denied()
        };
        for item in spec.split(',') {
            grant.push_entry(item)?;
        }
        Ok(grant)
    }

    /// Parses zero or more CLI `--grant-net` values. Empty slice denies all access.
    pub fn parse_many(specs: &[String], max_connections: usize) -> IoResult<Self> {
        if specs.is_empty() {
            return Ok(Self::denied());
        }
        let mut grant = Self {
            max_connections,
            ..Self::denied()
        };
        for spec in specs {
            if spec.is_empty() {
                return Err(IoError::new(
                    IoErrorKind::InvalidInput,
                    "empty `--grant-net` specification",
                ));
            }
            for item in spec.split(',') {
                grant.push_entry(item)?;
            }
        }
        Ok(grant)
    }

    fn push_entry(&mut self, raw: &str) -> IoResult<()> {
        if raw.is_empty() || raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
            return Err(IoError::new(
                IoErrorKind::InvalidInput,
                format!("invalid `--grant-net` `{raw}`"),
            ));
        }
        if raw == "loopback" {
            let v4 = NetRule {
                host: HostPattern::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                port: PortSpec::Any,
            };
            let v6 = NetRule {
                host: HostPattern::Ip(IpAddr::V6(Ipv6Addr::LOCALHOST)),
                port: PortSpec::Any,
            };
            self.bind_addrs.push(SocketAddr::loopback(0));
            self.connect_addrs.push(SocketAddr::loopback(0));
            self.listen_rules.push(v4.clone());
            self.listen_rules.push(v6.clone());
            self.connect_rules.push(v4);
            self.connect_rules.push(v6);
            return Ok(());
        }
        if let Some(port_s) = raw.strip_prefix("127.0.0.1:") {
            let port = parse_exact_port(port_s, raw)?;
            let rule = NetRule {
                host: HostPattern::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                port: PortSpec::Exact(port),
            };
            self.bind_addrs.push(SocketAddr::loopback(port));
            self.connect_addrs.push(SocketAddr::loopback(port));
            self.listen_rules.push(rule.clone());
            self.connect_rules.push(rule);
            return Ok(());
        }
        if let Some(rest) = raw.strip_prefix("listen:") {
            let (host_s, port) = split_host_port_spec(rest, raw)?;
            let ip = parse_ip_literal(host_s).ok_or_else(|| {
                IoError::new(
                    IoErrorKind::InvalidInput,
                    format!("invalid listen IP in `--grant-net` `{raw}` (hostnames are not allowed for listen)"),
                )
            })?;
            if let IpAddr::V4(v4) = ip {
                self.bind_addrs.push(SocketAddr::new(
                    v4.octets(),
                    match port {
                        PortSpec::Any => 0,
                        PortSpec::Exact(p) => p,
                    },
                ));
            }
            self.listen_rules.push(NetRule {
                host: HostPattern::Ip(ip),
                port,
            });
            return Ok(());
        }
        if let Some(rest) = raw.strip_prefix("connect:") {
            let (host_s, port) = split_host_port_spec(rest, raw)?;
            let host = if let Some(ip) = parse_ip_literal(host_s) {
                HostPattern::Ip(ip)
            } else {
                let norm = normalize_hostname(host_s).map_err(|_| {
                    IoError::new(
                        IoErrorKind::InvalidInput,
                        format!("invalid connect host in `--grant-net` `{raw}`"),
                    )
                })?;
                self.allow_dns = true;
                HostPattern::Hostname(norm)
            };
            if let HostPattern::Ip(IpAddr::V4(v4)) = host {
                self.connect_addrs.push(SocketAddr::new(
                    v4.octets(),
                    match port {
                        PortSpec::Any => 0,
                        PortSpec::Exact(p) => p,
                    },
                ));
            }
            self.connect_rules.push(NetRule { host, port });
            return Ok(());
        }
        Err(IoError::new(
            IoErrorKind::InvalidInput,
            format!(
                "invalid `--grant-net` `{raw}` (expected loopback|127.0.0.1:PORT|listen:IP:PORT|connect:HOST_OR_IP:PORT)"
            ),
        ))
    }

    /// Returns `Ok(())` if binding IPv4 `addr` is granted.
    pub fn check_bind(&self, addr: SocketAddr) -> IoResult<()> {
        let std_addr = std::net::SocketAddr::new(IpAddr::V4(Ipv4Addr::from(addr.ip)), addr.port);
        if self.bind_addrs.iter().any(|g| addr_matches(*g, addr))
            || self.listen_rules.iter().any(|r| r.matches_ip(std_addr))
        {
            Ok(())
        } else {
            Err(IoError::new(
                IoErrorKind::PermissionDenied,
                format!("Net bind denied for {std_addr}"),
            ))
        }
    }

    /// Returns `Ok(())` if binding IPv4 or IPv6 `addr` is granted.
    pub fn check_listen_std(&self, addr: std::net::SocketAddr) -> IoResult<()> {
        if self.listen_rules.iter().any(|r| r.matches_ip(addr)) {
            return Ok(());
        }
        if let std::net::SocketAddr::V4(v4) = addr {
            let legacy = SocketAddr::new(v4.ip().octets(), v4.port());
            if self.bind_addrs.iter().any(|g| addr_matches(*g, legacy)) {
                return Ok(());
            }
        }
        Err(IoError::new(
            IoErrorKind::PermissionDenied,
            format!("Net listen denied for {addr}"),
        ))
    }

    /// Returns `Ok(())` if connecting to IPv4 `addr` is granted.
    pub fn check_connect(&self, addr: SocketAddr) -> IoResult<()> {
        let std_addr = std::net::SocketAddr::new(IpAddr::V4(Ipv4Addr::from(addr.ip)), addr.port);
        if self.connect_addrs.iter().any(|g| addr_matches(*g, addr))
            || self.connect_rules.iter().any(|r| r.matches_ip(std_addr))
        {
            Ok(())
        } else {
            Err(IoError::new(
                IoErrorKind::PermissionDenied,
                format!("Net connect denied for {std_addr}"),
            ))
        }
    }

    /// Returns `Ok(())` if connecting to IPv4 or IPv6 literal `addr` is granted.
    pub fn check_connect_std(&self, addr: std::net::SocketAddr) -> IoResult<()> {
        if self.connect_rules.iter().any(|r| r.matches_ip(addr)) {
            return Ok(());
        }
        if let std::net::SocketAddr::V4(v4) = addr {
            let legacy = SocketAddr::new(v4.ip().octets(), v4.port());
            if self.connect_addrs.iter().any(|g| addr_matches(*g, legacy)) {
                return Ok(());
            }
        }
        Err(IoError::new(
            IoErrorKind::PermissionDenied,
            format!("Net connect denied for {addr}"),
        ))
    }

    /// Returns `Ok(())` if connecting to DNS hostname `normalized_host` on `port` is granted.
    pub fn check_connect_host(&self, normalized_host: &str, port: u16) -> IoResult<()> {
        if port == 0 {
            return Err(IoError::new(
                IoErrorKind::InvalidInput,
                "connect port must be in 1..=65535",
            ));
        }
        if self
            .connect_rules
            .iter()
            .any(|r| r.matches_host(normalized_host, port))
        {
            Ok(())
        } else {
            Err(IoError::new(
                IoErrorKind::PermissionDenied,
                format!("Net connect denied for {normalized_host}:{port}"),
            ))
        }
    }

    /// Returns true if any connect rule permits resolving/connecting to IP literal `ip`.
    pub fn allows_resolve_ip(&self, ip: IpAddr) -> bool {
        if self.connect_rules.iter().any(|r| matches!(r.host, HostPattern::Ip(rip) if rip == ip)) {
            return true;
        }
        matches!(ip, IpAddr::V4(v4) if self.connect_addrs.iter().any(|a| a.ip == v4.octets()))
    }

    /// Returns true if any connect rule permits resolving normalized hostname `normalized_host`.
    pub fn allows_resolve_host(&self, normalized_host: &str) -> bool {
        self.connect_rules
            .iter()
            .any(|r| matches!(&r.host, HostPattern::Hostname(h) if h == normalized_host))
    }

    /// Monotonically narrows this network grant to a subset of already-granted
    /// rules, connection cap, and DNS permission.
    pub fn narrow(
        &self,
        spec: &str,
        max_connections: usize,
        allow_dns: bool,
    ) -> IoResult<Self> {
        if allow_dns && !self.allow_dns {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "cannot widen Net grant to enable DNS",
            ));
        }
        if max_connections > self.max_connections {
            return Err(IoError::new(
                IoErrorKind::PermissionDenied,
                "cannot raise max_connections beyond parent Net grant",
            ));
        }
        let child = Self::parse(spec, max_connections)?;
        for rule in &child.listen_rules {
            if !self.listen_rules.iter().any(|parent| rule_subset_of(rule, parent)) {
                return Err(IoError::new(
                    IoErrorKind::PermissionDenied,
                    format!("cannot widen Net listen grant for {:?}:{:?}", rule.host, rule.port),
                ));
            }
        }
        for rule in &child.connect_rules {
            if !self.connect_rules.iter().any(|parent| rule_subset_of(rule, parent)) {
                return Err(IoError::new(
                    IoErrorKind::PermissionDenied,
                    format!("cannot widen Net connect grant for {:?}:{:?}", rule.host, rule.port),
                ));
            }
        }
        Ok(Self {
            allow_dns: self.allow_dns && allow_dns,
            ..child
        })
    }
}

fn rule_subset_of(child: &NetRule, parent: &NetRule) -> bool {
    if child.host != parent.host {
        return false;
    }
    match (child.port, parent.port) {
        (_, PortSpec::Any) => true,
        (PortSpec::Exact(cp), PortSpec::Exact(pp)) => cp == pp,
        (PortSpec::Any, PortSpec::Exact(_)) => false,
    }
}

fn addr_matches(grant: SocketAddr, target: SocketAddr) -> bool {
    grant.ip == target.ip && (grant.port == 0 || grant.port == target.port)
}

fn parse_exact_port(port_s: &str, raw: &str) -> IoResult<u16> {
    if port_s.is_empty() || !port_s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(IoError::new(
            IoErrorKind::InvalidInput,
            format!("invalid `--grant-net` port in `{raw}`"),
        ));
    }
    let port: u16 = port_s.parse().map_err(|_| {
        IoError::new(
            IoErrorKind::InvalidInput,
            format!("invalid `--grant-net` port in `{raw}`"),
        )
    })?;
    if port == 0 {
        return Err(IoError::new(
            IoErrorKind::InvalidInput,
            format!(
                "invalid `--grant-net` port `0` in `{raw}` (use `loopback` or `*` for ephemeral ports, or 1..=65535)"
            ),
        ));
    }
    Ok(port)
}

fn split_host_port_spec<'a>(rest: &'a str, raw: &str) -> IoResult<(&'a str, PortSpec)> {
    let (host_s, port_s) = if let Some(after_open) = rest.strip_prefix('[') {
        let (ip_s, tail) = after_open.split_once("]:").ok_or_else(|| {
            IoError::new(
                IoErrorKind::InvalidInput,
                format!("invalid bracketed IPv6 in `--grant-net` `{raw}`"),
            )
        })?;
        // Bracketed host must be a valid IPv6 literal, never a hostname or IPv4.
        if ip_s.contains('%') || Ipv6Addr::from_str(ip_s).is_err() {
            return Err(IoError::new(
                IoErrorKind::InvalidInput,
                format!("invalid IPv6 address in `--grant-net` `{raw}`"),
            ));
        }
        (&rest[..ip_s.len() + 2], tail)
    } else {
        rest.rsplit_once(':').ok_or_else(|| {
            IoError::new(
                IoErrorKind::InvalidInput,
                format!("missing port in `--grant-net` `{raw}`"),
            )
        })?
    };
    let port = if port_s == "*" {
        PortSpec::Any
    } else {
        PortSpec::Exact(parse_exact_port(port_s, raw)?)
    };
    Ok((host_s, port))
}

/// Parses a strict IPv4 literal or bracketed IPv6 literal (`[addr]`), rejecting zone IDs.
fn parse_ip_literal(raw: &str) -> Option<IpAddr> {
    if let Some(inner) = raw.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        if inner.contains('%') {
            return None;
        }
        return Ipv6Addr::from_str(inner).ok().map(IpAddr::V6);
    }
    if raw.contains(':') || raw.contains('%') {
        return None;
    }
    Ipv4Addr::from_str(raw).ok().map(IpAddr::V4)
}

/// Parses an IPv4 or bracketed IPv6 literal without brackets stripped (`::1` or `[::1]`)
/// for `connect_tcp_host` targets.
pub fn parse_host_ip_literal(raw: &str) -> Option<IpAddr> {
    if let Some(ip) = parse_ip_literal(raw) {
        return Some(ip);
    }
    if raw.contains('%') || raw.contains('[') || raw.contains(']') {
        return None;
    }
    Ipv6Addr::from_str(raw).ok().map(IpAddr::V6)
}

/// Parses a strict `ip:port` or `[ipv6]:port` socket address (no hostnames, no zone IDs).
pub fn parse_ip_port(raw: &str) -> IoResult<std::net::SocketAddr> {
    if raw.is_empty() || raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(IoError::new(IoErrorKind::InvalidInput, "invalid socket address"));
    }
    if let Some(after_open) = raw.strip_prefix('[') {
        let (ip_s, port_s) = after_open.split_once("]:").ok_or_else(|| {
            IoError::new(IoErrorKind::InvalidInput, "invalid IPv6 socket address")
        })?;
        if ip_s.contains('%') || port_s.is_empty() || !port_s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(IoError::new(IoErrorKind::InvalidInput, "invalid IPv6 socket address"));
        }
        let ip = Ipv6Addr::from_str(ip_s)
            .map_err(|_| IoError::new(IoErrorKind::InvalidInput, "invalid IPv6 address"))?;
        let port: u16 = port_s
            .parse()
            .map_err(|_| IoError::new(IoErrorKind::InvalidInput, "invalid socket port"))?;
        return Ok(std::net::SocketAddr::new(IpAddr::V6(ip), port));
    }
    let (ip_s, port_s) = raw.rsplit_once(':').ok_or_else(|| {
        IoError::new(IoErrorKind::InvalidInput, "invalid socket address")
    })?;
    if port_s.is_empty() || !port_s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(IoError::new(IoErrorKind::InvalidInput, "invalid socket port"));
    }
    let ip = Ipv4Addr::from_str(ip_s)
        .map_err(|_| IoError::new(IoErrorKind::InvalidInput, "invalid IPv4 address"))?;
    let port: u16 = port_s
        .parse()
        .map_err(|_| IoError::new(IoErrorKind::InvalidInput, "invalid socket port"))?;
    Ok(std::net::SocketAddr::new(IpAddr::V4(ip), port))
}

/// Validates and normalizes an ASCII DNS hostname (lowercased, single optional trailing dot
/// stripped). Rejects wildcards, schemes, NUL/whitespace, and numeric/hex/octal IP bypasses.
pub fn normalize_hostname(raw: &str) -> IoResult<String> {
    if raw.is_empty() || raw.len() > 254 || raw.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err(IoError::new(IoErrorKind::InvalidInput, "invalid hostname"));
    }
    let trimmed = raw.strip_suffix('.').unwrap_or(raw);
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(IoError::new(IoErrorKind::InvalidInput, "invalid hostname"));
    }
    let mut out = String::with_capacity(trimmed.len());
    let mut last_label = "";
    for (idx, label) in trimmed.split('.').enumerate() {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(IoError::new(IoErrorKind::InvalidInput, "invalid hostname"));
        }
        if idx > 0 {
            out.push('.');
        }
        let lower = label.to_ascii_lowercase();
        out.push_str(&lower);
        last_label = label;
    }
    // Reject obfuscated numeric/octal/hex IPv4 forms such as 2130706433, 0177.0.0.1,
    // 0x7f000001, or 127.1 (strict canonical IPv4 literals enter via parse_ip_literal).
    let last_lower = last_label.to_ascii_lowercase();
    if last_lower.bytes().all(|b| b.is_ascii_digit())
        || (last_lower.starts_with("0x")
            && last_lower.len() > 2
            && last_lower[2..].bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(IoError::new(
            IoErrorKind::InvalidInput,
            "numeric hostname rejected",
        ));
    }
    Ok(out)
}

/// Returns `true` if a DNS-resolved IP address falls inside any private, loopback,
/// link-local, unspecified, CGNAT, ULA, multicast, or embedded-private IPv6 range.
pub fn is_forbidden_resolved_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4.octets()),
        IpAddr::V6(v6) => is_forbidden_ipv6(v6.octets()),
    }
}

fn is_forbidden_ipv4(octets: [u8; 4]) -> bool {
    let [a, b, c, _] = octets;
    a == 0
        || a == 10
        || (a == 100 && (64..=127).contains(&b))
        || a == 127
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19))
        || a >= 224
}

fn is_forbidden_ipv6(ip: [u8; 16]) -> bool {
    if ip[..12] == [0; 12] {
        return true; // ::/96 (::, ::1, deprecated IPv4-compatible)
    }
    if ip[..10] == [0; 10] && ip[10] == 0xff && ip[11] == 0xff {
        return is_forbidden_ipv4([ip[12], ip[13], ip[14], ip[15]]); // ::ffff:0:0/96
    }
    if ip[..8] == [0; 8] && ip[8] == 0xff && ip[9] == 0xff && ip[10] == 0 && ip[11] == 0 {
        return is_forbidden_ipv4([ip[12], ip[13], ip[14], ip[15]]); // ::ffff:0:0:0/96
    }
    if ip[..4] == [0x00, 0x64, 0xff, 0x9b] && ip[4..12] == [0; 8] {
        return is_forbidden_ipv4([ip[12], ip[13], ip[14], ip[15]]); // 64:ff9b::/96
    }
    if ip[..6] == [0x00, 0x64, 0xff, 0x9b, 0x00, 0x01] {
        return true; // 64:ff9b:1::/48
    }
    if ip[0] == 0x01 && ip[1] == 0x00 && ip[2..8] == [0; 6] {
        return true; // 100::/64
    }
    if ip[..4] == [0x20, 0x01, 0x00, 0x00] {
        return true; // 2001::/32 Teredo
    }
    if ip[0] == 0x20 && ip[1] == 0x02 {
        return is_forbidden_ipv4([ip[2], ip[3], ip[4], ip[5]]); // 2002::/16 6to4
    }
    (ip[0] & 0xfe) == 0xfc
        || (ip[0] == 0xfe && (ip[1] & 0xc0) == 0x80)
        || (ip[0] == 0xfe && (ip[1] & 0xc0) == 0xc0)
        || ip[0] == 0xff
}
