//! Offline-first `add_package` engine supporting pinned Git repositories and static signed
//! JSON index registries with SHA-256 + RFC 8032 Ed25519 verification into `.slime/vendor/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::ed25519::verify_package_signature;
use crate::manifest::{is_safe_git_rev, is_valid_pkg_ident};
use crate::trust::{build_card_from_resolved, TrustCard};
use crate::vendor::install_package_to;
use crate::{hash_package_dir, resolve_package_graph, Lockfile, Manifest, TargetKind};

/// Source specification passed to [`add_package`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddRequest {
    /// Pinned Git repository URL/path and commit revision (resolved to a full hex commit SHA).
    Git {
        /// Local filesystem path or `file://`/remote Git URL.
        url: String,
        /// Commit hash, tag, or ref to pin to its exact commit SHA.
        rev: String,
        /// Optional expected Ed25519 public key (lowercase hex).
        ed25519_pubkey: Option<String>,
        /// Optional Ed25519 signature over the package digest (lowercase hex).
        ed25519_sig: Option<String>,
    },
    /// Static directory-layout JSON index registry (`<registry>/index/<name>.json`).
    Registry {
        /// Root directory of the static index registry.
        registry: PathBuf,
        /// Package identifier.
        name: String,
        /// Exact semantic version to fetch and verify.
        version: semver::Version,
        /// Optional pinned Ed25519 public key (rejects releases signed by any other key).
        trusted_pubkey_hex: Option<String>,
    },
}

/// Result returned by [`add_package`], including the verified [`TrustCard`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddResult {
    /// Canonical package name installed.
    pub name: String,
    /// Installed semantic version string.
    pub version: String,
    /// Pinned commit SHA if installed from Git.
    pub git_rev: Option<String>,
    /// Offline cache directory under `.slime/vendor/`.
    pub vendor_dir: PathBuf,
    /// Verified SHA-256 package tree digest.
    pub sha256: String,
    /// Verified Ed25519 public key if signed.
    pub ed25519_pubkey: Option<String>,
    /// Verified Ed25519 signature if signed.
    pub ed25519_sig: Option<String>,
    /// Security and footprint Trust Card computed for the newly added package.
    pub trust_card: TrustCard,
}

#[derive(Clone, Debug)]
pub(crate) struct IndexEntry {
    pub(crate) version: String,
    pub(crate) path: String,
    pub(crate) sha256: String,
    pub(crate) ed25519_pubkey: String,
    pub(crate) ed25519_sig: String,
}

/// Installs a pinned Git or signed static-registry package into `client/.slime/vendor/`,
/// updates `client/slime.toml` and `client/slime.lock`, and returns its [`TrustCard`].
pub fn add_package(
    client: &Path,
    request: &AddRequest,
    target: TargetKind,
) -> Result<AddResult, String> {
    let manifest_path = client.join("slime.toml");
    let orig_manifest = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
    Manifest::parse(&orig_manifest)?;

    let lock_path = client.join("slime.lock");
    let prior_lock: Option<Lockfile> = if lock_path.is_file() {
        Lockfile::load(&lock_path).ok()
    } else {
        None
    };
    let mut registry_pin = None;
    let (pkg_name, pkg_ver, git_rev, vendor_dir, sha256, pubkey, sig, dep_toml) = match request {
        AddRequest::Git {
            url,
            rev,
            ed25519_pubkey,
            ed25519_sig,
        } => install_from_git(client, url, rev, ed25519_pubkey.as_deref(), ed25519_sig.as_deref())?,
        AddRequest::Registry {
            registry,
            name,
            version,
            trusted_pubkey_hex,
        } => {
            crate::registry::validate_registry_name(name)?;
            let prior_pin = prior_lock
                .as_ref()
                .and_then(|lf| lf.packages.iter().find(|p| p.name == *name));
            let (tuple, pin) = install_from_registry(
                client,
                registry,
                name,
                version,
                trusted_pubkey_hex.as_deref(),
                None,
                prior_pin,
            )?;
            registry_pin = pin;
            tuple
        }
    };

    let updated_manifest = upsert_dependency_toml(&orig_manifest, &pkg_name, &dep_toml)?;
    Manifest::parse(&updated_manifest)?;

    let prior_pins: BTreeMap<String, crate::LockedPackage> = prior_lock
        .as_ref()
        .map(|lf| {
            lf.packages
                .iter()
                .map(|p| (p.name.clone(), p.clone()))
                .collect()
        })
        .unwrap_or_default();

    fs::write(&manifest_path, &updated_manifest)
        .map_err(|e| format!("failed to write {}: {e}", manifest_path.display()))?;

    let trust_card = match resolve_package_graph(client, target) {
        Ok(graph) => {
            let mut lockfile = graph.to_lockfile();
            for entry in &mut lockfile.packages {
                if entry.name == pkg_name {
                    if let (Some(pk), Some(s)) = (&pubkey, &sig) {
                        entry.ed25519_pubkey = Some(pk.clone());
                        entry.ed25519_sig = Some(s.clone());
                    }
                    if let Some(pin) = &registry_pin {
                        entry.registry_log_seq = Some(pin.seq);
                        entry.registry_log_hash = Some(pin.hash.clone());
                        entry.registry_log_pubkey = Some(pin.log_pubkey.clone());
                    }
                } else if let Some(prior) = prior_pins.get(&entry.name) {
                    if let (Some(pk), Some(s)) = (&prior.ed25519_pubkey, &prior.ed25519_sig) {
                        entry.ed25519_pubkey = Some(pk.clone());
                        entry.ed25519_sig = Some(s.clone());
                    }
                    entry.registry_log_seq = prior.registry_log_seq;
                    entry.registry_log_hash = prior.registry_log_hash.clone();
                    entry.registry_log_pubkey = prior.registry_log_pubkey.clone();
                }
            }
            if let Err(err) = lockfile.save(&lock_path) {
                let _ = fs::write(&manifest_path, &orig_manifest);
                return Err(err);
            }
            let resolved = graph
                .packages
                .get(&pkg_name)
                .ok_or_else(|| format!("added package `{pkg_name}` missing from resolved graph"))?;
            build_card_from_resolved(&graph, resolved, None)
        }
        Err(diags) => {
            let only_unknown_imports = !diags.is_empty()
                && diags
                    .iter()
                    .all(|d| d.message.contains("imports unknown dependency or module"));
            if !only_unknown_imports {
                let _ = fs::write(&manifest_path, &orig_manifest);
                let msg = diags
                    .into_iter()
                    .map(|d| d.message)
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(format!("failed to resolve graph after adding `{pkg_name}`: {msg}"));
            }
            // Client may still have other un-added imports; validate the added package directly
            // and defer `slime.lock` until the remaining imports are added.
            eprintln!(
                "warning: deferred slime.lock update for `{}` ({} unresolved import(s))",
                client.display(),
                diags.len()
            );
            let dep_graph = match resolve_package_graph(&vendor_dir, target) {
                Ok(g) => g,
                Err(dep_diags) => {
                    let _ = fs::write(&manifest_path, &orig_manifest);
                    let msg = dep_diags
                        .into_iter()
                        .map(|d| d.message)
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(format!("added package `{pkg_name}` failed to resolve: {msg}"));
                }
            };
            let resolved = dep_graph
                .packages
                .get(&pkg_name)
                .ok_or_else(|| format!("added package `{pkg_name}` missing from its own graph"))?;
            build_card_from_resolved(&dep_graph, resolved, None)
        }
    };

    Ok(AddResult {
        name: pkg_name,
        version: pkg_ver,
        git_rev,
        vendor_dir,
        sha256,
        ed25519_pubkey: pubkey,
        ed25519_sig: sig,
        trust_card,
    })
}

#[allow(clippy::type_complexity)]
fn install_from_git(
    client: &Path,
    url: &str,
    rev: &str,
    pubkey: Option<&str>,
    sig: Option<&str>,
) -> Result<(String, String, Option<String>, PathBuf, String, Option<String>, Option<String>, String), String> {
    if url.is_empty() || url.starts_with('-') {
        return Err(format!("invalid git URL `{url}`"));
    }
    if rev.is_empty() || rev.starts_with('-') {
        return Err(format!("invalid git revision `{rev}`"));
    }
    if pubkey.is_some() != sig.is_some() {
        return Err("git signature pinning requires both `ed25519_pubkey` and `ed25519_sig`".to_owned());
    }

    let stage = std::env::temp_dir().join(format!(
        "slime_git_add_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&stage);
    let result = (|| -> Result<_, String> {
        run_git(&["clone", "--no-checkout", "--", url, &stage.to_string_lossy()])?;
        let commit_ref = format!("{rev}^{{commit}}");
        let resolved_rev = run_git(&["-C", &stage.to_string_lossy(), "rev-parse", "--verify", &commit_ref])?
            .trim()
            .to_ascii_lowercase();
        if !is_safe_git_rev(&resolved_rev) {
            return Err(format!("resolved git commit `{resolved_rev}` is not a valid hex hash"));
        }
        run_git(&["-C", &stage.to_string_lossy(), "checkout", "--detach", &resolved_rev])?;

        let manifest = Manifest::load(&stage.join("slime.toml"))?;
        let meta = manifest
            .package
            .as_ref()
            .ok_or("git repository does not contain a `[package]` manifest")?;
        let digest = hash_package_dir(&stage)?;
        if let (Some(pk), Some(s)) = (pubkey, sig) {
            verify_package_signature(pk, &meta.name, &meta.version.to_string(), &digest, s)?;
        }
        let vendor_dir = client
            .join(".slime/vendor")
            .join(&meta.name)
            .join(&resolved_rev);
        install_package_to(&stage, &vendor_dir, &manifest, &digest)?;
        let dep_toml = format!(
            "{{ git = \"{}\", rev = \"{resolved_rev}\" }}",
            escape_toml(url)
        );
        Ok((
            meta.name.clone(),
            meta.version.to_string(),
            Some(resolved_rev),
            vendor_dir,
            digest,
            pubkey.map(str::to_ascii_lowercase),
            sig.map(str::to_ascii_lowercase),
            dep_toml,
        ))
    })();
    let _ = fs::remove_dir_all(&stage);
    result
}

fn registry_entry(registry: &Path, name: &str, version: &semver::Version) -> Result<IndexEntry, String> {
    if !is_valid_pkg_ident(name) {
        return Err(format!("invalid package name `{name}`"));
    }
    let index_path = registry.join("index").join(format!("{name}.json"));
    let index_text = fs::read_to_string(&index_path)
        .map_err(|e| format!("failed to read registry index {}: {e}", index_path.display()))?;
    let ver_str = version.to_string();
    let mut entries = parse_index_json(&index_text)?.into_iter().filter(|e| e.version == ver_str);
    let entry = entries.next().ok_or_else(|| format!("package `{name}@{version}` not found in registry index"))?;
    if entries.next().is_some() {
        return Err(format!("ambiguous registry index for `{name}@{version}`"));
    }
    Ok(entry)
}

fn yank_marker(registry: &Path, name: &str, version: &semver::Version) -> PathBuf {
    registry.join("index").join(format!("{name}@{version}.yanked"))
}

/// Withdraw one exact version from a local static index. The empty marker is
/// published by one exclusive create, without rewriting the index or sources.
pub fn yank_registry_version(registry: &Path, name: &str, version: &semver::Version) -> Result<(), String> {
    let index = registry.join("index");
    if !fs::symlink_metadata(&index).is_ok_and(|m| m.is_dir()) {
        return Err(format!("expected local registry index directory at {}", index.display()));
    }
    registry_entry(registry, name, version)?;
    let marker = yank_marker(registry, name, version);
    match fs::File::create_new(&marker) {
        Ok(file) => file.sync_all().map_err(|e| format!("syncing {}: {e}", marker.display())),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists
            && fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file() && m.len() == 0) => Ok(()),
        Err(e) => Err(format!("cannot mark {}: {e}", marker.display())),
    }
}

/// Rehydrate a signed dependency (exact pin or version range) from a local
/// registry. Never change the client's dependency declarations, grants or lockfile.
pub fn restore_registry_package(client: &Path, name: &str) -> Result<PathBuf, String> {
    let manifest = Manifest::load(&client.join("slime.toml"))?;
    let (registry, version) = match manifest.dependencies.get(name).map(|dep| &dep.source) {
        Some(crate::DepSource::Registry { registry, version }) => {
            (registry.clone(), version.clone())
        }
        Some(crate::DepSource::RegistryRange { registry, req }) => {
            let lock = Lockfile::load(&client.join("slime.lock"))?;
            let pin = lock.packages.iter().find(|p| p.name == name)
                .ok_or_else(|| format!("missing signed lock entry for `{name}`"))?;
            let version: semver::Version = pin.version.parse().map_err(|e| {
                format!("locked version for `{name}` is not valid semver: {e}")
            })?;
            if !req.matches(&version) {
                return Err(format!(
                    "signed lock version `{version}` for `{name}` does not satisfy manifest range `{req}`"
                ));
            }
            (registry.clone(), version)
        }
        _ => {
            return Err(format!("expected direct registry dependency `{name}` in slime.toml"));
        }
    };
    let lock = Lockfile::load(&client.join("slime.lock"))?;
    let pin = lock.packages.iter().find(|p| p.name == name)
        .ok_or_else(|| format!("missing signed lock entry for `{name}`"))?;
    let registry = client.join(registry);
    let index_file = registry.join("index").join(format!("{name}.json"));
    if index_file.is_file() {
        let ((_, _, _, vendor, ..), _) =
            install_from_registry(client, &registry, name, &version, None, Some(pin), Some(pin))?;
        return Ok(vendor);
    }
    crate::vendor::restore_package_from_store(client, pin)
}

#[allow(clippy::type_complexity)]
fn install_from_registry(
    client: &Path,
    registry: &Path,
    name: &str,
    version: &semver::Version,
    trusted_pubkey_hex: Option<&str>,
    locked: Option<&crate::LockedPackage>,
    prior: Option<&crate::LockedPackage>,
) -> Result<
    (
        (String, String, Option<String>, PathBuf, String, Option<String>, Option<String>, String),
        Option<crate::registry::RegistryPin>,
    ),
    String,
> {
    crate::registry::validate_registry_name(name)?;
    let entry = registry_entry(registry, name, version)?;
    let ver_str = version.to_string();
    if let Some(pin) = locked {
        if pin.version != ver_str
            || pin.source != format!("sha256:{}", entry.sha256.to_ascii_lowercase())
            || pin.git_rev.is_some() || pin.sha256 != entry.sha256.to_ascii_lowercase()
            || pin.ed25519_pubkey.as_deref() != Some(&entry.ed25519_pubkey.to_ascii_lowercase())
            || pin.ed25519_sig.as_deref() != Some(&entry.ed25519_sig.to_ascii_lowercase())
        {
            return Err(format!("signed lock mismatch for `{name}@{version}`; refusing restore"));
        }
    } else {
        match fs::symlink_metadata(yank_marker(registry, name, version)) {
            Ok(_) => return Err(format!(
                "registry version `{name}@{version}` was yanked. Select another version or use `slime restore {name}` with an existing signed lock."
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot read yank status for `{name}@{version}`: {e}")),
        }
    }
    let registry_pin =
        crate::registry::verify_registry_entry(registry, name, &ver_str, &entry.path, prior)?;
    let rel = Path::new(&entry.path);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!("registry entry path `{}` escapes registry root", entry.path));
    }
    let src_dir = registry.join(rel);
    let manifest = Manifest::load(&src_dir.join("slime.toml"))?;
    let meta = manifest
        .package
        .as_ref()
        .ok_or("registry package missing `[package]` section")?;
    if meta.name != name || meta.version != *version {
        return Err(format!(
            "registry package metadata mismatch: index requested `{name}@{ver_str}`, manifest has `{}@{}`",
            meta.name, meta.version
        ));
    }

    let digest = hash_package_dir(&src_dir)?;
    if !digest.eq_ignore_ascii_case(&entry.sha256) {
        return Err(format!(
            "SHA-256 mismatch for `{name}@{ver_str}`: index expects `{}`, package hashes to `{digest}`",
            entry.sha256
        ));
    }
    if let Some(expected_pk) = trusted_pubkey_hex {
        if !entry.ed25519_pubkey.eq_ignore_ascii_case(expected_pk) {
            return Err(format!(
                "untrusted signing key for `{name}@{ver_str}`: expected `{expected_pk}`, index has `{}`",
                entry.ed25519_pubkey
            ));
        }
    }
    verify_package_signature(
        &entry.ed25519_pubkey,
        name,
        &ver_str,
        &digest,
        &entry.ed25519_sig,
    )?;

    let vendor_dir = client.join(".slime/vendor").join(name).join(&ver_str);
    install_package_to(&src_dir, &vendor_dir, &manifest, &digest)?;
    let reg_str = registry.display().to_string();
    let dep_toml = format!(
        "{{ registry = \"{}\", version = \"{ver_str}\" }}",
        escape_toml(&reg_str)
    );
    Ok((
        (
            name.to_owned(),
            ver_str,
            None,
            vendor_dir,
            digest,
            Some(entry.ed25519_pubkey.to_ascii_lowercase()),
            Some(entry.ed25519_sig.to_ascii_lowercase()),
            dep_toml,
        ),
        registry_pin,
    ))
}

fn run_git(args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .output()
        .map_err(|e| format!("failed to invoke `git`: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn upsert_dependency_toml(text: &str, dep_name: &str, entry_rhs: &str) -> Result<String, String> {
    let new_line = format!("{dep_name} = {entry_rhs}");
    let lines: Vec<&str> = text.lines().collect();
    let mut in_deps = false;
    let mut deps_header_idx = None;
    let mut deps_end_idx = lines.len();
    let mut existing_idx = None;

    for (idx, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_deps {
                deps_end_idx = idx;
                break;
            }
            if trimmed == "[dependencies]" {
                in_deps = true;
                deps_header_idx = Some(idx);
            }
        } else if in_deps {
            if let Some((lhs, _)) = trimmed.split_once('=') {
                if lhs.trim() == dep_name {
                    existing_idx = Some(idx);
                }
            }
        }
    }

    let mut out_lines: Vec<String> = lines.iter().map(|s| (*s).to_owned()).collect();
    match (deps_header_idx, existing_idx) {
        (Some(_), Some(i)) => out_lines[i] = new_line,
        (Some(_), None) => out_lines.insert(deps_end_idx, new_line),
        (None, _) => {
            if !out_lines.is_empty() && !out_lines.last().is_some_and(String::is_empty) {
                out_lines.push(String::new());
            }
            out_lines.push("[dependencies]".to_owned());
            out_lines.push(new_line);
        }
    }
    let mut out = out_lines.join("\n");
    out.push('\n');
    Ok(out)
}

fn escape_toml(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

// Minimal strict zero-dep JSON parser for static registry index files.
enum JsonVal {
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(BTreeMap<String, JsonVal>),
    Other,
}

pub(crate) fn parse_index_json(input: &str) -> Result<Vec<IndexEntry>, String> {
    let mut cur = input;
    let root = parse_json_val(&mut cur)?;
    cur = cur.trim_start();
    if !cur.is_empty() {
        return Err("trailing characters in registry index JSON".to_owned());
    }
    let arr = match root {
        JsonVal::Arr(a) => a,
        JsonVal::Obj(mut m) => match m.remove("versions") {
            Some(JsonVal::Arr(a)) => a,
            _ => return Err("registry index JSON object missing `versions` array".to_owned()),
        },
        _ => return Err("registry index JSON must be an object or array".to_owned()),
    };
    let mut entries = Vec::with_capacity(arr.len());
    for item in arr {
        let JsonVal::Obj(mut map) = item else {
            return Err("registry index version entry must be a JSON object".to_owned());
        };
        let mut take_str = |k: &str| -> Result<String, String> {
            match map.remove(k) {
                Some(JsonVal::Str(s)) => Ok(s),
                _ => Err(format!("registry index entry missing string field `{k}`")),
            }
        };
        entries.push(IndexEntry {
            version: take_str("version")?,
            path: take_str("path")?,
            sha256: take_str("sha256")?,
            ed25519_pubkey: take_str("ed25519_pubkey")?,
            ed25519_sig: take_str("ed25519_sig")?,
        });
    }
    Ok(entries)
}

fn parse_json_val(s: &mut &str) -> Result<JsonVal, String> {
    *s = s.trim_start();
    let first = s
        .as_bytes()
        .first()
        .copied()
        .ok_or_else(|| "unexpected EOF in JSON".to_owned())?;
    match first {
        b'"' => Ok(JsonVal::Str(parse_json_str(s)?)),
        b'[' => {
            *s = &s[1..];
            let mut items = Vec::new();
            loop {
                *s = s.trim_start();
                if let Some(rest) = s.strip_prefix(']') {
                    *s = rest;
                    return Ok(JsonVal::Arr(items));
                }
                items.push(parse_json_val(s)?);
                *s = s.trim_start();
                if let Some(rest) = s.strip_prefix(',') {
                    *s = rest;
                } else if let Some(rest) = s.strip_prefix(']') {
                    *s = rest;
                    return Ok(JsonVal::Arr(items));
                } else {
                    return Err("expected `,` or `]` in JSON array".to_owned());
                }
            }
        }
        b'{' => {
            *s = &s[1..];
            let mut map = BTreeMap::new();
            loop {
                *s = s.trim_start();
                if let Some(rest) = s.strip_prefix('}') {
                    *s = rest;
                    return Ok(JsonVal::Obj(map));
                }
                let key = parse_json_str(s)?;
                *s = s.trim_start();
                let Some(after_colon) = s.strip_prefix(':') else {
                    return Err("expected `:` in JSON object".to_owned());
                };
                *s = after_colon;
                let val = parse_json_val(s)?;
                map.insert(key, val);
                *s = s.trim_start();
                if let Some(rest) = s.strip_prefix(',') {
                    *s = rest;
                } else if let Some(rest) = s.strip_prefix('}') {
                    *s = rest;
                    return Ok(JsonVal::Obj(map));
                } else {
                    return Err("expected `,` or `}` in JSON object".to_owned());
                }
            }
        }
        _ => {
            let end = s
                .find([',', ']', '}', ' ', '\t', '\r', '\n'])
                .unwrap_or(s.len());
            *s = &s[end..];
            Ok(JsonVal::Other)
        }
    }
}

fn parse_json_str(s: &mut &str) -> Result<String, String> {
    let Some(rest) = s.strip_prefix('"') else {
        return Err("expected JSON string".to_owned());
    };
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((i, ch)) = chars.next() {
        match ch {
            '"' => {
                *s = &rest[i + 1..];
                return Ok(out);
            }
            '\\' => match chars.next() {
                Some((_, '"')) => out.push('"'),
                Some((_, '\\')) => out.push('\\'),
                Some((_, '/')) => out.push('/'),
                Some((_, 'n')) => out.push('\n'),
                Some((_, 'r')) => out.push('\r'),
                Some((_, 't')) => out.push('\t'),
                _ => return Err("unsupported JSON escape".to_owned()),
            },
            c => out.push(c),
        }
    }
    Err("unterminated JSON string".to_owned())
}
