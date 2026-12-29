//! Resolve the Mach-O dependency graph on the build machine, then make every
//! non-system edge relative to the image loading it in the finished bundle.

use super::write_file_mode;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn inspect(path: &Path) -> Result<(Vec<String>, Vec<String>), String> {
    let output = Command::new("otool")
        .arg("-l")
        .arg(path)
        .output()
        .map_err(|e| format!("failed to run otool: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "otool failed for {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let mut deps = Vec::new();
    let mut paths = Vec::new();
    let text = String::from_utf8_lossy(&output.stdout);
    let mut command = "";
    for line in text.lines().map(str::trim) {
        if let Some(cmd) = line.strip_prefix("cmd ") {
            command = cmd;
        } else if let Some((field, _)) = line.rsplit_once(" (offset ") {
            let (key, values) = match command {
                "LC_RPATH" => ("path ", &mut paths),
                "LC_LOAD_DYLIB" | "LC_REEXPORT_DYLIB" | "LC_LOAD_WEAK_DYLIB" => {
                    ("name ", &mut deps)
                }
                _ => continue,
            };
            if let Some(value) = field.strip_prefix(key) {
                super::push_unique(values, value.to_owned());
            }
        }
    }
    Ok((deps, paths))
}

fn expand(path: &str, executable: &Path, loader: &Path) -> PathBuf {
    let path = Path::new(path);
    if let Ok(part) = path.strip_prefix("@executable_path") {
        return executable.join(part);
    }
    if let Ok(part) = path.strip_prefix("@loader_path") {
        return loader.join(part);
    }
    path.to_owned()
}

fn is_system(path: &str) -> bool {
    path.starts_with("/usr/lib/") || path.starts_with("/System/Library/")
}

pub(super) fn stage_executable(
    source: &Path,
    executable: &Path,
    frameworks: &Path,
    includes: &[PathBuf],
) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut queue = VecDeque::from([(source.to_owned(), executable.to_owned(), Vec::new())]);
    let mut bundled = BTreeMap::new();
    for lib in includes
        .iter()
        .filter(|lib| lib.extension().is_some_and(|s| s == "dylib"))
    {
        let name = lib
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid dylib name")?;
        if bundled.insert(name.to_owned(), lib.clone()).is_some() {
            return Err(format!("duplicate --include dylib `{name}`"));
        }
        queue.push_back((lib.clone(), frameworks.join(name), Vec::new()));
    }
    let root = source.parent().unwrap_or(Path::new("."));
    while let Some((original, target, inherited)) = queue.pop_front() {
        if target != executable {
            fs::create_dir_all(frameworks)
                .map_err(|e| format!("failed to create {}: {e}", frameworks.display()))?;
        }
        let bytes =
            fs::read(&original).map_err(|e| format!("cannot read {}: {e}", original.display()))?;
        write_file_mode(&target, &bytes, 0o755)?;
        if !cfg!(target_os = "macos") {
            continue;
        }
        let (deps, paths) = inspect(&original)?;
        let loader = original.parent().unwrap_or(Path::new("."));
        let search: Vec<_> = paths
            .iter()
            .map(|path| expand(path, root, loader))
            .chain(inherited)
            .collect();
        let mut args = Vec::new();
        if target != executable {
            let name = target
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("invalid dylib name")?;
            args.extend(["-id".to_owned(), format!("@rpath/{name}")]);
        }
        for path in paths {
            if path.starts_with('/') && !is_system(&path) {
                args.extend(["-delete_rpath".to_owned(), path]);
            }
        }
        for dep in deps.into_iter().filter(|dep| !is_system(dep)) {
            let name = Path::new(&dep)
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("invalid Mach-O dependency")?;
            if !name.ends_with(".dylib") {
                return Err(format!(
                    "unsupported external framework `{dep}` in {}",
                    original.display()
                ));
            }
            if let Some(existing) = bundled.get(name) {
                if Path::new(&dep).is_absolute()
                    && !includes.contains(existing)
                    && fs::canonicalize(&dep).ok() != fs::canonicalize(existing).ok()
                {
                    return Err(format!(
                        "conflicting paths for `{name}`: {} and {dep}",
                        existing.display()
                    ));
                }
            } else {
                let library = if let Some(relative) = dep.strip_prefix("@rpath/") {
                    search
                        .iter()
                        .map(|dir| dir.join(relative))
                        .find(|path| path.is_file())
                } else {
                    Some(expand(&dep, root, loader)).filter(|path| path.is_file())
                }
                .ok_or_else(|| {
                    format!(
                        "cannot resolve `{dep}` in {}, pass --include PATH/{name}",
                        original.display()
                    )
                })?;
                bundled.insert(name.to_owned(), library.clone());
                queue.push_back((library, frameworks.join(name), search.clone()));
            }
            let relative = if target == executable {
                "../Frameworks/"
            } else {
                ""
            };
            let new_name = format!("@loader_path/{relative}{name}");
            if dep != new_name {
                args.extend(["-change".to_owned(), dep, new_name]);
            }
        }
        if !args.is_empty() {
            let output = Command::new("install_name_tool")
                .args(args)
                .arg(&target)
                .output()
                .map_err(|e| format!("failed to run install_name_tool: {e}"))?;
            if !output.status.success() {
                return Err(format!(
                    "cannot relocate {}: {}",
                    target.display(),
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
        }
    }
    Ok(bundled)
}

/// The Apple linker includes AccessKit statically, so otool cannot enumerate it.
pub(super) fn accesskit_notices() -> Result<String, String> {
    let Some((includes, library)) = slime_llvm::driver::find_native_accesskit(true) else {
        return Ok(String::new());
    };
    if !library.join("libaccesskit.a").is_file() {
        return Ok(String::new());
    }
    let mut notices = String::new();
    let root = includes.parent().ok_or("invalid AccessKit SDK path")?;
    for name in [
        "LICENSE-APACHE",
        "LICENSE-MIT",
        "LICENSE.chromium",
        "LICENSE",
    ] {
        let path = root.join(name);
        if path.is_file() {
            let text = fs::read_to_string(&path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            notices.push_str(&format!("\nAccessKit {name}\n\n{text}\n"));
        }
    }
    if notices.is_empty() {
        eprintln!(
            "warning: no AccessKit license notice under {}",
            root.display()
        );
    }
    Ok(notices)
}
