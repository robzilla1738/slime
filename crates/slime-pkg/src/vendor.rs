//! Offline installation of immutable source packages.

use std::fs;
use std::path::{Path, PathBuf};

use crate::{hash::collect_slime_files, hash_package_dir, DepSource, Manifest};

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
    if destination.try_exists().map_err(|e| e.to_string())? {
        if hash_package_dir(destination)? == digest {
            return Ok(());
        }
        return Err(format!(
            "cache contains different sources for `{}@{}` at `{}`. Verify the cache or publish a new version",
            meta.name,
            meta.version,
            destination.display()
        ));
    }
    let mut files = vec!["slime.toml".to_owned()];
    collect_slime_files(source, source, &mut files)?;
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
        {
            return Err("package changed while staging. Retry from a stable source tree".into());
        }
        fs::rename(&stage, destination).map_err(|e| format!("cannot publish cache entry: {e}"))
    };
    if let Err(error) = install() {
        let _ = fs::remove_dir_all(&stage);
        return Err(error);
    }
    Ok(())
}
