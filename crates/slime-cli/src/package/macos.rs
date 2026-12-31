//! Resolve the Mach-O dependency graph on the build machine, then make every
//! non-system edge relative to the image loading it in the finished bundle.

use super::write_file_mode;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MachOHeaders {
    deps: Vec<(String, bool)>, // (install_name, is_weak)
    rpaths: Vec<String>,
    uuid: Option<String>,
}

fn parse_otool_load_commands(text: &str) -> MachOHeaders {
    let mut headers = MachOHeaders::default();
    let mut command = "";
    for line in text.lines().map(str::trim) {
        if let Some(cmd) = line.strip_prefix("cmd ") {
            command = cmd;
        } else if command == "LC_UUID" {
            if let Some(val) = line.strip_prefix("uuid ").map(str::trim) {
                if !val.is_empty() && headers.uuid.is_none() {
                    headers.uuid = Some(val.to_ascii_uppercase());
                }
            }
        } else if let Some((field, _)) = line.rsplit_once(" (offset ") {
            match command {
                "LC_RPATH" => {
                    if let Some(value) = field.strip_prefix("path ") {
                        super::push_unique(&mut headers.rpaths, value.to_owned());
                    }
                }
                "LC_LOAD_DYLIB" | "LC_REEXPORT_DYLIB" => {
                    if let Some(value) = field.strip_prefix("name ") {
                        if let Some(existing) = headers.deps.iter_mut().find(|(n, _)| n == value) {
                            existing.1 = false;
                        } else {
                            headers.deps.push((value.to_owned(), false));
                        }
                    }
                }
                "LC_LOAD_WEAK_DYLIB" => {
                    if let Some(value) = field.strip_prefix("name ") {
                        if !headers.deps.iter().any(|(n, _)| n == value) {
                            headers.deps.push((value.to_owned(), true));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    headers
}

fn inspect(path: &Path) -> Result<MachOHeaders, String> {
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
    Ok(parse_otool_load_commands(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

/// Returns `true` when a Mach-O 64-bit little-endian file contains a `__DWARF` segment.
#[allow(dead_code)]
pub(super) fn macho_has_dwarf(path: &Path) -> bool {
    let Ok(data) = fs::read(path) else { return false };
    if data.len() < 32 || &data[..4] != b"\xcf\xfa\xed\xfe" {
        return false;
    }
    let ncmds = u32::from_le_bytes(data[16..20].try_into().unwrap_or([0; 4])) as usize;
    let mut off = 32usize;
    for _ in 0..ncmds {
        if off + 8 > data.len() {
            return false;
        }
        let cmd = u32::from_le_bytes(data[off..off + 4].try_into().unwrap_or([0; 4]));
        let cmdsize = u32::from_le_bytes(data[off + 4..off + 8].try_into().unwrap_or([0; 4])) as usize;
        if cmdsize < 8 || off.saturating_add(cmdsize) > data.len() {
            return false;
        }
        if cmd == 0x19 && cmdsize >= 24 {
            let seg = &data[off + 8..off + 24];
            let end = seg.iter().position(|&b| b == 0).unwrap_or(seg.len());
            if &seg[..end] == b"__DWARF" {
                return true;
            }
        }
        off += cmdsize;
    }
    false
}

/// Extracts the primary `LC_UUID` from a Mach-O executable or `.dSYM` DWARF binary.
#[allow(dead_code)]
pub(super) fn binary_uuid(path: &Path) -> Result<Option<String>, String> {
    if !cfg!(target_os = "macos") {
        return Ok(None);
    }
    Ok(inspect(path)?.uuid)
}

/// Verifies a signed macOS `.app` bundle using Apple's `codesign --verify --deep --strict`.
#[allow(dead_code)]
pub(super) fn verify_signature(app_dir: &Path) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let out = Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app_dir)
        .output()
        .map_err(|e| format!("failed to run codesign --verify: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "codesign verification failed for {} ({}): {}",
            app_dir.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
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
        let headers = inspect(&original)?;
        // Canonicalize symlinked dylibs (e.g. /opt/homebrew/lib/libfoo.dylib -> Cellar/...)
        // so @loader_path resolves relative to the real Cellar directory when needed.
        let canonical = fs::canonicalize(&original).unwrap_or_else(|_| original.clone());
        let loader = canonical.parent().unwrap_or(Path::new("."));
        let orig_loader = original.parent().unwrap_or(Path::new("."));
        let mut search: Vec<PathBuf> = headers
            .rpaths
            .iter()
            .flat_map(|path| {
                let first = expand(path, root, loader);
                let second = expand(path, root, orig_loader);
                if first == second {
                    vec![first]
                } else {
                    vec![first, second]
                }
            })
            .chain(inherited)
            .collect();
        // Homebrew keg-only or sibling opt/lib fallback when resolving @rpath inside a formula
        // (<prefix>/Cellar/<formula>/<version>/lib).
        if let Some(cellar_dir) = loader
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
        {
            if cellar_dir.file_name().is_some_and(|n| n == "Cellar") {
                if let Some(brew_lib) = cellar_dir.parent().map(|p| p.join("lib")) {
                    super::push_unique(&mut search, brew_lib);
                }
            }
        }
        let mut args = Vec::new();
        if target != executable {
            let name = target
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("invalid dylib name")?;
            args.extend(["-id".to_owned(), format!("@rpath/{name}")]);
        }
        for path in headers.rpaths {
            if path.starts_with('/') && !is_system(&path) {
                args.extend(["-delete_rpath".to_owned(), path]);
            }
        }
        for (dep, is_weak) in headers.deps.into_iter().filter(|(dep, _)| !is_system(dep)) {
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
                let resolved = if let Some(relative) = dep.strip_prefix("@rpath/") {
                    search
                        .iter()
                        .map(|dir| dir.join(relative))
                        .find(|path| path.is_file())
                } else {
                    Some(expand(&dep, root, loader))
                        .filter(|path| path.is_file())
                        .or_else(|| {
                            Some(expand(&dep, root, orig_loader)).filter(|path| path.is_file())
                        })
                };
                let Some(library) = resolved else {
                    if is_weak {
                        eprintln!(
                            "warning: optional weak dylib `{dep}` referenced by {} not found on build host",
                            original.display()
                        );
                        continue;
                    }
                    return Err(format!(
                        "cannot resolve `{dep}` in {}, pass --include PATH/{name}",
                        original.display()
                    ));
                };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_otool_rpath_weak_and_uuid() {
        let sample = r#"
Load command 10
     cmd LC_UUID
 cmdsize 24
    uuid 12345678-90ab-cdef-1234-567890abcdef
Load command 12
          cmd LC_LOAD_DYLIB
      cmdsize 56
         name /opt/homebrew/opt/harfbuzz/lib/libharfbuzz.0.dylib (offset 24)
Load command 13
          cmd LC_LOAD_WEAK_DYLIB
      cmdsize 56
         name @rpath/liboptional.dylib (offset 24)
Load command 14
          cmd LC_RPATH
      cmdsize 40
         path @loader_path/../lib (offset 12)
"#;
        let parsed = parse_otool_load_commands(sample);
        assert_eq!(
            parsed.uuid.as_deref(),
            Some("12345678-90AB-CDEF-1234-567890ABCDEF")
        );
        assert_eq!(
            parsed.deps,
            vec![
                ("/opt/homebrew/opt/harfbuzz/lib/libharfbuzz.0.dylib".to_owned(), false),
                ("@rpath/liboptional.dylib".to_owned(), true),
            ]
        );
        assert_eq!(parsed.rpaths, vec!["@loader_path/../lib".to_owned()]);
    }
}
