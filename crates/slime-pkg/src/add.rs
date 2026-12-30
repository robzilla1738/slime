//! Offline-first `add_package` engine supporting pinned Git repositories and static signed
//! JSON index registries with SHA-256 + RFC 8032 Ed25519 verification into `.slime/vendor/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::registry::verify_package_release_signature;
use crate::manifest::{is_safe_git_rev, is_valid_pkg_ident};
use crate::trust::{build_card_from_resolved, TrustCard};
use crate::vendor::install_package_to;
use crate::{hash_package_dir, Lockfile, Manifest, TargetKind};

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
    pub(crate) native_inputs_sha256: Option<String>,
    pub(crate) ed25519_pubkey: String,
    pub(crate) ed25519_sig: String,
}

/// Explicit dependency grants supplied when adding or upgrading a package.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AddGrants {
    /// Explicitly granted capabilities for the dependency.
    pub capabilities: Vec<String>,
    /// Explicitly permits foreign/`trusted = true` code in the dependency closure.
    pub allow_trusted: bool,
    /// Optional explicit native link allowlist for the dependency.
    pub allow_links: Option<Vec<String>>,
    /// Explicitly granted host tools for the dependency.
    pub allow_host_tools: Vec<String>,
}

/// Installs a pinned Git or signed static-registry package into `client/.slime/vendor/`,
/// updates `client/slime.toml` and `client/slime.lock`, and returns its [`TrustCard`].
pub fn add_package(
    client: &Path,
    request: &AddRequest,
    target: TargetKind,
) -> Result<AddResult, String> {
    add_package_with_grants(client, request, target, &AddGrants::default())
}

/// Installs or updates a package with explicit grants, enforcing passive install,
/// native-input immutability, owner-change approval, and full rollback on failure.
pub fn add_package_with_grants(
    client: &Path,
    request: &AddRequest,
    target: TargetKind,
    grants: &AddGrants,
) -> Result<AddResult, String> {
    let manifest_path = client.join("slime.toml");
    let orig_manifest = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
    let parsed_orig_manifest = Manifest::parse(&orig_manifest)?;

    let lock_path = client.join("slime.lock");
    let orig_lock_bytes: Option<Vec<u8>> = if lock_path.is_file() {
        Some(
            fs::read(&lock_path)
                .map_err(|e| format!("failed to read {}: {e}", lock_path.display()))?,
        )
    } else {
        None
    };
    let prior_lock: Option<Lockfile> = if lock_path.is_file() {
        Some(Lockfile::load(&lock_path)?)
    } else {
        None
    };
    let mut registry_pin = None;
    let mut vendor_existed = false;
    let store_root = client.join(".slime/store/sha256");
    let pre_store_entries: std::collections::BTreeSet<_> = fs::read_dir(&store_root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    let (pkg_name, pkg_ver, git_rev, vendor_dir, sha256, pubkey, sig, base_dep_toml) = match request {
        AddRequest::Git {
            url,
            rev,
            ed25519_pubkey,
            ed25519_sig,
        } => install_from_git(
            client,
            url,
            rev,
            ed25519_pubkey.as_deref(),
            ed25519_sig.as_deref(),
            &mut vendor_existed,
        )?,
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
            let (tuple, pin, existed) = install_from_registry(
                client,
                registry,
                name,
                version,
                trusted_pubkey_hex.as_deref(),
                None,
                prior_pin,
            )?;
            vendor_existed = existed;
            registry_pin = pin;
            tuple
        }
    };

    let rollback = |vendor_dir: &Path, vendor_existed: bool| {
        let _ = fs::write(&manifest_path, &orig_manifest);
        match &orig_lock_bytes {
            Some(bytes) => {
                let _ = fs::write(&lock_path, bytes);
            }
            None => {
                let _ = fs::remove_file(&lock_path);
            }
        }
        if !vendor_existed {
            let _ = fs::remove_dir_all(vendor_dir);
            if let Some(parent) = vendor_dir.parent() {
                let _ = fs::remove_dir(parent);
            }
            let store_entry = store_root.join(&sha256);
            if let Some(name) = store_entry.file_name() {
                if !pre_store_entries.contains(name) {
                    let _ = fs::remove_dir_all(&store_entry);
                }
            }
        }
    };

    let dep_toml = merge_dep_grants(
        &base_dep_toml,
        parsed_orig_manifest.dependencies.get(&pkg_name),
        grants,
    );
    let updated_manifest = match upsert_dependency_toml(&orig_manifest, &pkg_name, &dep_toml) {
        Ok(m) => m,
        Err(e) => {
            rollback(&vendor_dir, vendor_existed);
            return Err(e);
        }
    };
    if let Err(e) = Manifest::parse(&updated_manifest) {
        rollback(&vendor_dir, vendor_existed);
        return Err(e);
    }

    let prior_pins: BTreeMap<String, crate::LockedPackage> = prior_lock
        .as_ref()
        .map(|lf| {
            lf.packages
                .iter()
                .map(|p| (p.name.clone(), p.clone()))
                .collect()
        })
        .unwrap_or_default();

    if let Err(e) = fs::write(&manifest_path, &updated_manifest) {
        rollback(&vendor_dir, vendor_existed);
        return Err(format!("failed to write {}: {e}", manifest_path.display()));
    }

    let trust_card = match crate::graph::resolve_with_options(
        client,
        target,
        None,
        &mut slime_diagnostics::SourceMap::new(),
        &[],
        &BTreeMap::new(),
        None,
    ) {
        Ok((graph, _linked)) => {
            let perm_diags = crate::trust::verify_package_permissions_with_files(&graph, None, None);
            if !perm_diags.is_empty() {
                rollback(&vendor_dir, vendor_existed);
                let msg = perm_diags
                    .into_iter()
                    .map(|d| d.message)
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(msg);
            }
            for (name, prior) in &prior_pins {
                if let Some(pkg) = graph.packages.get(name) {
                    if name == &graph.root_name {
                        continue;
                    }
                    let new_native = crate::hash::native_inputs_digest(&pkg.native_inputs);
                    if prior.native_inputs_sha256 != new_native
                        && (prior.native_inputs_sha256.is_some() || new_native.is_some())
                    {
                        let path = graph.dependency_path(name).join(" -> ");
                        rollback(&vendor_dir, vendor_existed);
                        return Err(format!(
                            "changed native input in dependency `{name}` (path: {path}): lock expects {:?}, candidate has {:?}",
                            prior.native_inputs_sha256, new_native
                        ));
                    }
                }
            }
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
                        entry.owner_pubkey = Some(pin.owner_pubkey.clone());
                    } else if let Some(pk) = &pubkey {
                        entry.owner_pubkey = Some(pk.clone());
                    }
                } else if let Some(prior) = prior_pins.get(&entry.name) {
                    if let (Some(pk), Some(s)) = (&prior.ed25519_pubkey, &prior.ed25519_sig) {
                        entry.ed25519_pubkey = Some(pk.clone());
                        entry.ed25519_sig = Some(s.clone());
                    }
                    entry.registry_log_seq = prior.registry_log_seq;
                    entry.registry_log_hash = prior.registry_log_hash.clone();
                    entry.registry_log_pubkey = prior.registry_log_pubkey.clone();
                    entry.owner_pubkey = prior.owner_pubkey.clone();
                }
            }
            if let Err(err) = lockfile.save(&lock_path) {
                rollback(&vendor_dir, vendor_existed);
                return Err(err);
            }
            let resolved = match graph.packages.get(&pkg_name) {
                Some(r) => r,
                None => {
                    rollback(&vendor_dir, vendor_existed);
                    return Err(format!("added package `{pkg_name}` missing from resolved graph"));
                }
            };
            let mut card = build_card_from_resolved(&graph, resolved, None);
            card.owner_pubkey = registry_pin
                .as_ref()
                .map(|p| p.owner_pubkey.clone())
                .or_else(|| pubkey.clone());
            card
        }
        Err(diags) => {
            let only_unknown_imports = !diags.is_empty()
                && diags
                    .iter()
                    .all(|d| d.message.contains("imports unknown dependency or module"));
            if !only_unknown_imports {
                rollback(&vendor_dir, vendor_existed);
                let msg = diags
                    .into_iter()
                    .map(|d| d.message)
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(format!("failed to resolve graph after adding `{pkg_name}`: {msg}"));
            }
            // Validate the added package directly even when other client imports are not added yet.
            let (dep_graph, _) = match crate::graph::resolve_with_options(
                &vendor_dir,
                target,
                None,
                &mut slime_diagnostics::SourceMap::new(),
                &[],
                &BTreeMap::new(),
                None,
            ) {
                Ok(g) => g,
                Err(dep_diags) => {
                    rollback(&vendor_dir, vendor_existed);
                    let msg = dep_diags
                        .into_iter()
                        .map(|d| d.message)
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(format!("added package `{pkg_name}` failed to resolve: {msg}"));
                }
            };
            let dep_perm = crate::trust::verify_package_permissions_with_files(&dep_graph, None, None);
            if !dep_perm.is_empty() {
                rollback(&vendor_dir, vendor_existed);
                let msg = dep_perm
                    .into_iter()
                    .map(|d| d.message)
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(msg);
            }
            let resolved = match dep_graph.packages.get(&pkg_name) {
                Some(r) => r,
                None => {
                    rollback(&vendor_dir, vendor_existed);
                    return Err(format!("added package `{pkg_name}` missing from its own graph"));
                }
            };
            let client_name = parsed_orig_manifest
                .package
                .as_ref()
                .map(|m| m.name.as_str())
                .unwrap_or("<root>");
            for (name, prior) in &prior_pins {
                if let Some(pkg) = dep_graph.packages.get(name) {
                    let new_native = crate::hash::native_inputs_digest(&pkg.native_inputs);
                    if prior.native_inputs_sha256 != new_native
                        && (prior.native_inputs_sha256.is_some() || new_native.is_some())
                    {
                        rollback(&vendor_dir, vendor_existed);
                        return Err(format!(
                            "changed native input in dependency `{name}` (path: {client_name} -> {name}): lock expects {:?}, candidate has {:?}",
                            prior.native_inputs_sha256, new_native
                        ));
                    }
                }
            }
            let parsed_updated = Manifest::parse(&updated_manifest).inspect_err(|_| {
                rollback(&vendor_dir, vendor_existed);
            })?;
            if let Some(edge) = parsed_updated.dependencies.get(&pkg_name) {
                let mut missing_caps = Vec::new();
                for cap in dep_graph.transitive_capabilities(&pkg_name) {
                    if !edge.capabilities.contains(&cap) {
                        missing_caps.push(cap);
                    }
                }
                if !missing_caps.is_empty() {
                    rollback(&vendor_dir, vendor_existed);
                    return Err(format!(
                        "capability escalation in dependency `{pkg_name}` (path: {client_name} -> {pkg_name}): requires [{}], not granted by `{client_name}`",
                        missing_caps.join(", ")
                    ));
                }
                let mut missing_tools = Vec::new();
                for tool in dep_graph.transitive_host_tools(&pkg_name) {
                    if !edge.allow_host_tools.contains(&tool) {
                        missing_tools.push(tool);
                    }
                }
                if !missing_tools.is_empty() {
                    rollback(&vendor_dir, vendor_existed);
                    return Err(format!(
                        "host_tools escalation in dependency `{pkg_name}` (path: {client_name} -> {pkg_name}): requires [{}], not granted by `{client_name}`",
                        missing_tools.join(", ")
                    ));
                }
                if (!dep_graph.trusted_closure(&pkg_name).is_empty()
                    || !resolved.native_inputs.is_empty())
                    && !edge.allow_trusted
                {
                    rollback(&vendor_dir, vendor_existed);
                    return Err(format!(
                        "trusted escalation in dependency `{pkg_name}` (path: {client_name} -> {pkg_name}): declares foreign/trusted code, not granted by `{client_name}` (UNRESTRICTED foreign code may perform any action)"
                    ));
                }
                if let Some(allow_links) = &edge.allow_links {
                    let missing_links: Vec<String> = dep_graph
                        .transitive_links(&pkg_name)
                        .into_iter()
                        .filter(|l| !allow_links.contains(l))
                        .collect();
                    if !missing_links.is_empty() {
                        rollback(&vendor_dir, vendor_existed);
                        return Err(format!(
                            "native link escalation in dependency `{pkg_name}` (path: {client_name} -> {pkg_name}): requires [{}], not allowed by `{client_name}`",
                            missing_links.join(", ")
                        ));
                    }
                }
            }
            if !resolved.install_actions.is_empty() {
                rollback(&vendor_dir, vendor_existed);
                return Err(format!(
                    "undeclared install action in dependency `{pkg_name}` (path: {client_name} -> {pkg_name}): [{}]",
                    resolved.install_actions.join(", ")
                ));
            }
            if !resolved.symlinks.is_empty() {
                rollback(&vendor_dir, vendor_existed);
                return Err(format!(
                    "symlink not permitted in dependency `{pkg_name}` (path: {client_name} -> {pkg_name}): [{}]",
                    resolved.symlinks.join(", ")
                ));
            }
            eprintln!(
                "warning: deferred slime.lock update for `{}` ({} unresolved import(s))",
                client.display(),
                diags.len()
            );
            let mut card = build_card_from_resolved(&dep_graph, resolved, None);
            card.owner_pubkey = registry_pin
                .as_ref()
                .map(|p| p.owner_pubkey.clone())
                .or_else(|| pubkey.clone());
            card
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

fn merge_dep_grants(
    base_dep_toml: &str,
    existing: Option<&crate::DepSpec>,
    grants: &AddGrants,
) -> String {
    let mut caps: Vec<String> = existing.map(|d| d.capabilities.clone()).unwrap_or_default();
    caps.extend(grants.capabilities.iter().cloned());
    caps.sort();
    caps.dedup();
    let allow_trusted = grants.allow_trusted || existing.is_some_and(|d| d.allow_trusted);
    let allow_links: Option<Vec<String>> = match &grants.allow_links {
        Some(list) => {
            let mut merged = list.clone();
            merged.sort();
            merged.dedup();
            Some(merged)
        }
        None => existing.and_then(|d| d.allow_links.clone()),
    };
    let mut allow_host_tools: Vec<String> =
        existing.map(|d| d.allow_host_tools.clone()).unwrap_or_default();
    allow_host_tools.extend(grants.allow_host_tools.iter().cloned());
    allow_host_tools.sort();
    allow_host_tools.dedup();

    let mut extras = Vec::new();
    if !caps.is_empty() {
        let vals = caps
            .iter()
            .map(|c| format!("\"{}\"", escape_toml(c)))
            .collect::<Vec<_>>()
            .join(", ");
        extras.push(format!("capabilities = [{vals}]"));
    }
    if allow_trusted {
        extras.push("allow_trusted = true".to_owned());
    }
    if let Some(links) = allow_links {
        let vals = links
            .iter()
            .map(|l| format!("\"{}\"", escape_toml(l)))
            .collect::<Vec<_>>()
            .join(", ");
        extras.push(format!("allow_links = [{vals}]"));
    }
    if !allow_host_tools.is_empty() {
        let vals = allow_host_tools
            .iter()
            .map(|t| format!("\"{}\"", escape_toml(t)))
            .collect::<Vec<_>>()
            .join(", ");
        extras.push(format!("allow_host_tools = [{vals}]"));
    }
    if extras.is_empty() {
        return base_dep_toml.to_owned();
    }
    let trimmed = base_dep_toml.trim_end();
    if let Some(inner) = trimmed.strip_suffix('}') {
        format!("{}, {} }}", inner.trim_end(), extras.join(", "))
    } else {
        base_dep_toml.to_owned()
    }
}

#[allow(clippy::type_complexity)]
fn install_from_git(
    client: &Path,
    url: &str,
    rev: &str,
    pubkey: Option<&str>,
    sig: Option<&str>,
    vendor_existed: &mut bool,
) -> Result<(String, String, Option<String>, PathBuf, String, Option<String>, Option<String>, String), String> {
    if url.is_empty() || url.starts_with('-') || url.contains("::") {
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
        let native_sha =
            crate::hash::native_inputs_digest(&crate::hash::scan_package_safety(&stage)?.native_inputs);
        if let (Some(pk), Some(s)) = (pubkey, sig) {
            verify_package_release_signature(
                pk,
                &meta.name,
                &meta.version.to_string(),
                &digest,
                native_sha.as_deref(),
                s,
            )?;
        }
        let vendor_dir = client
            .join(".slime/vendor")
            .join(&meta.name)
            .join(&resolved_rev);
        *vendor_existed = vendor_dir.exists();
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
    if crate::registry::is_hardened_registry(registry) {
        return Err(
            "hardened log-backed registry requires signed `yank_registry_package` instead of an unsigned `.yanked` marker"
                .to_owned(),
        );
    }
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
        let ((_, _, _, vendor, ..), _, _) = install_from_registry(
            client,
            &registry,
            name,
            &version,
            None,
            Some(pin),
            Some(pin),
        )?;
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
        bool,
    ),
    String,
> {
    crate::registry::validate_registry_name(name)?;
    let entry = registry_entry(registry, name, version)?;
    let ver_str = version.to_string();
    let entry_sha = entry.sha256.to_ascii_lowercase();
    if let Some(pin) = locked {
        let content_source = format!("sha256:{entry_sha}");
        let legacy_source_match = (pin.source.starts_with("path:")
            || pin.source.starts_with("git:"))
            && pin.sha256 == entry_sha;
        if pin.version != ver_str
            || (pin.source != content_source && !legacy_source_match)
            || pin.git_rev.is_some()
            || pin.sha256 != entry_sha
            || pin.native_inputs_sha256.as_deref().map(str::to_ascii_lowercase)
                != entry.native_inputs_sha256.as_deref().map(str::to_ascii_lowercase)
            || pin.ed25519_pubkey.as_deref() != Some(&entry.ed25519_pubkey.to_ascii_lowercase())
            || pin.ed25519_sig.as_deref() != Some(&entry.ed25519_sig.to_ascii_lowercase())
        {
            return Err(format!("signed lock mismatch for `{name}@{version}`; refusing restore"));
        }
    } else if !crate::registry::is_hardened_registry(registry) {
        match fs::symlink_metadata(yank_marker(registry, name, version)) {
            Ok(_) => return Err(format!(
                "registry version `{name}@{version}` was yanked. Select another version or use `slime restore {name}` with an existing signed lock."
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot read yank status for `{name}@{version}`: {e}")),
        }
    }
    let registry_pin = crate::registry::verify_registry_entry(
        registry,
        name,
        &ver_str,
        &entry.path,
        &entry.ed25519_pubkey,
        trusted_pubkey_hex,
        if locked.is_some() { None } else { prior },
    )?;
    if locked.is_none() && registry_pin.as_ref().is_some_and(|p| p.yanked) {
        return Err(format!(
            "registry version `{name}@{version}` was yanked in the signed public log. Select another version or use `slime restore {name}` with an existing signed lock."
        ));
    }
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
    let actual_native =
        crate::hash::native_inputs_digest(&crate::hash::scan_package_safety(&src_dir)?.native_inputs);
    let expected_native = entry
        .native_inputs_sha256
        .as_deref()
        .map(str::to_ascii_lowercase);
    if actual_native != expected_native {
        return Err(format!(
            "native input SHA-256 mismatch for `{name}@{ver_str}`: index expects {expected_native:?}, package hashes to {actual_native:?}"
        ));
    }
    verify_package_release_signature(
        &entry.ed25519_pubkey,
        name,
        &ver_str,
        &digest,
        actual_native.as_deref(),
        &entry.ed25519_sig,
    )?;

    let vendor_dir = client.join(".slime/vendor").join(name).join(&ver_str);
    let vendor_existed = vendor_dir.exists();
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
        vendor_existed,
    ))
}

fn run_git(args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(["-c", "protocol.ext.allow=never"])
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
        let version = take_str("version")?;
        let path = take_str("path")?;
        let sha256 = take_str("sha256")?;
        let ed25519_pubkey = take_str("ed25519_pubkey")?;
        let ed25519_sig = take_str("ed25519_sig")?;
        let native_inputs_sha256 = match map.remove("native_inputs_sha256") {
            None => None,
            Some(JsonVal::Str(s)) => Some(s),
            Some(_) => {
                return Err(
                    "registry index entry field `native_inputs_sha256` must be a string".to_owned(),
                );
            }
        };
        entries.push(IndexEntry {
            version,
            path,
            sha256,
            native_inputs_sha256,
            ed25519_pubkey,
            ed25519_sig,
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
                if map.contains_key(&key) {
                    return Err(format!("duplicate JSON key `{key}`"));
                }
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
