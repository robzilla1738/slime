//! Offline installation of immutable source packages.

use std::fs;
use std::path::{Path, PathBuf};

use crate::registry::verify_package_release_signature;
use crate::lockfile::{verify_lockfile_for_target, LockedPackage, Lockfile};
use crate::manifest::TargetKind;
use crate::{
    hash::{collect_slime_files, native_inputs_digest, scan_package_safety},
    hash_package_dir, resolve_package_graph, DepSource, Manifest,
};

/// Copy the manifest and its hashed sources into a client's versioned cache.
/// Reject path dependencies because relocating them changes what they resolve to.
pub fn vendor_package(source: &Path, client: &Path) -> Result<PathBuf, String> {
    Manifest::load(&client.join("slime.toml"))?;
    let manifest = Manifest::load(&source.join("slime.toml"))?;
    let meta = manifest
        .package
        .as_ref()
        .ok_or("expected a package, not a workspace")?;
    for dep in manifest.dependencies.values().chain(
        manifest
            .target_dependencies
            .values()
            .flat_map(|deps| deps.values()),
    ) {
        if matches!(dep.source, DepSource::Path(_)) {
            return Err(format!(
                "pin `{}` with a vendor version before distributing `{}`",
                dep.name, meta.name
            ));
        }
    }
    let safety = scan_package_safety(source)?;
    if !safety.install_actions.is_empty() {
        return Err(format!(
            "undeclared install action in `{}`: [{}] (Slime installs are strictly passive)",
            meta.name,
            safety.install_actions.join(", ")
        ));
    }
    if !safety.symlinks.is_empty() {
        return Err(format!(
            "symlink not permitted in `{}`: [{}]",
            meta.name,
            safety.symlinks.join(", ")
        ));
    }
    if !safety.native_inputs.is_empty() && !meta.trusted {
        let files: Vec<&str> = safety.native_inputs.keys().map(String::as_str).collect();
        return Err(format!(
            "undeclared native input in `{}`: [{}] requires `trusted = true`",
            meta.name,
            files.join(", ")
        ));
    }
    let parent = client.join(".slime/vendor").join(&meta.name);
    let destination = parent.join(meta.version.to_string());
    let digest = hash_package_dir(source)?;
    install_package_to(source, &destination, &manifest, &digest)?;
    Ok(destination)
}

/// Atomically stages and installs a verified package directory into `destination`,
/// rejecting divergent overwrites and ensuring `slime.toml` + `.slime` files match `digest`.
pub(crate) fn install_package_to(
    source: &Path,
    destination: &Path,
    manifest: &Manifest,
    digest: &str,
) -> Result<(), String> {
    let meta = manifest
        .package
        .as_ref()
        .ok_or("expected a package, not a workspace")?;
    let store_dir = content_store_for_destination(destination, digest);
    let safety = scan_package_safety(source)?;
    if !safety.install_actions.is_empty() {
        return Err(format!(
            "undeclared install action in `{}`: [{}] (Slime installs are strictly passive)",
            meta.name,
            safety.install_actions.join(", ")
        ));
    }
    if !safety.symlinks.is_empty() {
        return Err(format!(
            "symlink not permitted in `{}`: [{}]",
            meta.name,
            safety.symlinks.join(", ")
        ));
    }
    let expected_native_digest = native_inputs_digest(&safety.native_inputs);
    if destination.try_exists().map_err(|e| e.to_string())? {
        let dest_safety = scan_package_safety(destination)?;
        let dest_native = native_inputs_digest(&dest_safety.native_inputs);
        if hash_package_dir(destination)? == digest
            && dest_native == expected_native_digest
            && dest_safety.install_actions.is_empty()
            && dest_safety.symlinks.is_empty()
        {
            if let Some(store) = &store_dir {
                ensure_content_store(destination, store, digest, expected_native_digest.as_deref())?;
            }
            return Ok(());
        }
        return Err(format!(
            "cache contains different sources or native inputs for `{}@{}` at `{}`. Verify the cache or publish a new version",
            meta.name,
            meta.version,
            destination.display()
        ));
    }
    let mut files = vec!["slime.toml".to_owned()];
    collect_slime_files(source, source, &mut files)?;
    for rel in safety.native_inputs.keys() {
        files.push(rel.clone());
    }
    files.sort();
    files.dedup();
    let entry = manifest
        .primary_entry(source)
        .ok_or("package has no entry file")?;
    if !files
        .iter()
        .any(|path| path.ends_with(".slime") && source.join(path) == entry)
    {
        return Err("entry must be a local .slime file in the package digest".into());
    }
    let parent = destination
        .parent()
        .ok_or_else(|| format!("invalid vendor destination `{}`", destination.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("cannot create vendor cache: {e}"))?;
    let label = destination
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("pkg");
    let stage = parent.join(format!(".{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir(&stage).map_err(|e| format!("cannot stage {}: {e}", meta.name))?;
    let install = || -> Result<(), String> {
        for path in files {
            let to = stage.join(&path);
            if let Some(dir) = to.parent() {
                fs::create_dir_all(dir).map_err(|e| format!("cannot stage {path}: {e}"))?;
            }
            fs::copy(source.join(&path), to).map_err(|e| format!("cannot copy {path}: {e}"))?;
        }
        if hash_package_dir(&stage)? != digest
            || Manifest::load(&stage.join("slime.toml"))? != *manifest
            || native_inputs_digest(&scan_package_safety(&stage)?.native_inputs)
                != expected_native_digest
        {
            return Err("package changed while staging. Retry from a stable source tree".into());
        }
        if let Some(store) = &store_dir {
            ensure_content_store(&stage, store, digest, expected_native_digest.as_deref())?;
        }
        fs::rename(&stage, destination).map_err(|e| format!("cannot publish cache entry: {e}"))
    };
    if let Err(error) = install() {
        let _ = fs::remove_dir_all(&stage);
        return Err(error);
    }
    Ok(())
}


fn content_store_for_destination(destination: &Path, digest: &str) -> Option<PathBuf> {
    destination.ancestors().find_map(|ancestor| {
        if ancestor.file_name().and_then(|name| name.to_str()) == Some(".slime") {
            Some(ancestor.join("store/sha256").join(digest))
        } else {
            None
        }
    })
}

fn ensure_content_store(
    source: &Path,
    store: &Path,
    digest: &str,
    expected_native_digest: Option<&str>,
) -> Result<(), String> {
    if store.is_dir() {
        let existing = hash_package_dir(store)?;
        let existing_safety = scan_package_safety(store)?;
        let existing_native = native_inputs_digest(&existing_safety.native_inputs);
        if existing == digest
            && existing_native.as_deref() == expected_native_digest
            && existing_safety.install_actions.is_empty()
            && existing_safety.symlinks.is_empty()
        {
            return Ok(());
        }
        return Err(format!(
            "content store entry `{}` has different bytes or native inputs (`{existing}` != `{digest}`)",
            store.display()
        ));
    }
    let Some(parent) = store.parent() else {
        return Err(format!("invalid content store path `{}`", store.display()));
    };
    fs::create_dir_all(parent).map_err(|e| format!("cannot create content store: {e}"))?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stage = parent.join(format!(".store-{}-{nonce}", std::process::id()));
    let result = (|| -> Result<(), String> {
        fs::create_dir(&stage).map_err(|e| format!("cannot stage content store: {e}"))?;
        let safety = scan_package_safety(source)?;
        let mut files = vec!["slime.toml".to_owned()];
        collect_slime_files(source, source, &mut files)?;
        for rel in safety.native_inputs.keys() {
            files.push(rel.clone());
        }
        files.sort();
        files.dedup();
        for path in files {
            let to = stage.join(&path);
            if let Some(dir) = to.parent() {
                fs::create_dir_all(dir).map_err(|e| format!("cannot stage {path}: {e}"))?;
            }
            fs::copy(source.join(&path), to).map_err(|e| format!("cannot copy {path}: {e}"))?;
        }
        if hash_package_dir(&stage)? != digest
            || native_inputs_digest(&scan_package_safety(&stage)?.native_inputs).as_deref()
                != expected_native_digest
        {
            return Err("package changed while writing the content-addressed store".into());
        }
        fs::rename(&stage, store).map_err(|e| format!("cannot publish content store entry: {e}"))
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

/// Creates a self-contained offline mirror of a resolved, locked vendor tree:
/// verifies `slime.lock` (when present), writes every package into a
/// content-addressed store and preserves vendored selector paths.
pub fn create_offline_mirror(
    root_dir: &Path,
    target: TargetKind,
    mirror: &Path,
) -> Result<usize, String> {
    let canonical_root = fs::canonicalize(root_dir)
        .map_err(|e| format!("cannot resolve {}: {e}", root_dir.display()))?;
    let graph = resolve_package_graph(&canonical_root, target)
        .map_err(|diags| diags.into_iter().map(|d| d.message).collect::<Vec<_>>().join("; "))?;
    let actual = graph.to_lockfile();
    let lock_path = canonical_root.join("slime.lock");
    let lock = if lock_path.is_file() {
        let expected = Lockfile::load(&lock_path)?;
        if let Err(errs) = verify_lockfile_for_target(&actual, &expected, target) {
            return Err(errs.join("; "));
        }
        expected
    } else {
        actual
    };
    let vendor_root = canonical_root.join(".slime/vendor");
    if mirror.exists() {
        fs::remove_dir_all(mirror)
            .map_err(|e| format!("cannot replace mirror {}: {e}", mirror.display()))?;
    }
    fs::create_dir_all(mirror.join(".slime/vendor"))
        .map_err(|e| format!("cannot create mirror: {e}"))?;
    let mut count = 0usize;
    for pkg in graph.packages.values() {
        let store = mirror.join(".slime/store/sha256").join(&pkg.sha256);
        copy_package_tree(&pkg.root, &store)?;
        if hash_package_dir(&store)? != pkg.sha256 {
            return Err(format!("mirror content hash mismatch for `{}`", pkg.name));
        }
        if let Ok(relative) = pkg.root.strip_prefix(&vendor_root) {
            let destination = mirror.join(".slime/vendor").join(relative);
            copy_package_tree(&pkg.root, &destination)?;
        }
        count += 1;
    }
    fs::write(mirror.join("slime.lock"), lock.to_toml())
        .map_err(|e| format!("cannot write mirror lockfile: {e}"))?;
    Ok(count)
}

fn copy_package_tree(source: &Path, destination: &Path) -> Result<(), String> {
    let safety = scan_package_safety(source)?;
    if !safety.symlinks.is_empty() {
        return Err(format!(
            "symlink not permitted in `{}`: [{}]",
            source.display(),
            safety.symlinks.join(", ")
        ));
    }
    let mut files = vec!["slime.toml".to_owned()];
    collect_slime_files(source, source, &mut files)?;
    for rel in safety.native_inputs.keys() {
        files.push(rel.clone());
    }
    files.sort();
    files.dedup();
    if destination.exists() {
        let existing = hash_package_dir(destination)?;
        let expected = hash_package_dir(source)?;
        if existing == expected {
            return Ok(());
        }
        return Err(format!(
            "mirror already contains different sources at `{}`",
            destination.display()
        ));
    }
    let parent = destination
        .parent()
        .ok_or_else(|| format!("invalid mirror destination `{}`", destination.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("cannot create mirror directory: {e}"))?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let stage = parent.join(format!(".mirror-{}-{nonce}", std::process::id()));
    let result = (|| -> Result<(), String> {
        fs::create_dir(&stage).map_err(|e| format!("cannot stage mirror entry: {e}"))?;
        for path in files {
            let to = stage.join(&path);
            if let Some(dir) = to.parent() {
                fs::create_dir_all(dir).map_err(|e| format!("cannot stage {path}: {e}"))?;
            }
            fs::copy(source.join(&path), to).map_err(|e| format!("cannot copy {path}: {e}"))?;
        }
        if hash_package_dir(&stage)? != hash_package_dir(source)? {
            return Err("package changed while creating the offline mirror".into());
        }
        fs::rename(&stage, destination).map_err(|e| format!("cannot publish mirror entry: {e}"))
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

/// Rehydrates a missing vendored registry package from the local
/// content-addressed store while the registry itself is unreachable.
pub(crate) fn restore_package_from_store(client: &Path, pin: &LockedPackage) -> Result<PathBuf, String> {
    let (Some(pk), Some(sig)) = (&pin.ed25519_pubkey, &pin.ed25519_sig) else {
        return Err(format!(
            "missing signed lock entry for `{}`; cannot restore offline",
            pin.name
        ));
    };
    verify_package_release_signature(
        pk,
        &pin.name,
        &pin.version,
        &pin.sha256,
        pin.native_inputs_sha256.as_deref(),
        sig,
    )?;
    let store = client.join(".slime/store/sha256").join(&pin.sha256);
    if !store.is_dir() {
        return Err(format!(
            "package `{}` is missing from both registry and content store",
            pin.name
        ));
    }
    let digest = hash_package_dir(&store)?;
    if digest != pin.sha256 {
        return Err(format!(
            "content store entry for `{}` changed: lock expects `{}`, got `{digest}`",
            pin.name, pin.sha256
        ));
    }
    let safety = scan_package_safety(&store)?;
    if !safety.install_actions.is_empty() || !safety.symlinks.is_empty() {
        return Err(format!(
            "content store entry for `{}` contains forbidden install action or symlink",
            pin.name
        ));
    }
    let native_digest = native_inputs_digest(&safety.native_inputs);
    if native_digest != pin.native_inputs_sha256 {
        return Err(format!(
            "content store native inputs for `{}` changed: lock expects {:?}, got {native_digest:?}",
            pin.name, pin.native_inputs_sha256
        ));
    }
    let manifest = Manifest::load(&store.join("slime.toml"))?;
    let meta = manifest
        .package
        .as_ref()
        .ok_or("stored package missing `[package]` section")?;
    if meta.name != pin.name || meta.version.to_string() != pin.version {
        return Err(format!(
            "content store metadata mismatch for `{}@{}`",
            pin.name, pin.version
        ));
    }
    let destination = client
        .join(".slime/vendor")
        .join(&pin.name)
        .join(&pin.version);
    install_package_to(&store, &destination, &manifest, &pin.sha256)?;
    Ok(destination)
}
