//! Inspect ELF and PE imports as data. Never run a supplied executable (including via ldd).

use super::{find_on_path, PackageFormat};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) type Libraries = BTreeMap<String, PathBuf>;

fn library_dirs(binary: &Path, windows: bool) -> Vec<PathBuf> {
    let mut dirs = vec![binary.parent().unwrap_or(Path::new(".")).to_owned()];
    if windows {
        for var in [
            "SLIME_WINDOWS_SDL3_DIR",
            "SLIME_WINDOWS_ACCESSKIT_DIR",
            "SLIME_ACCESSKIT_DIR",
        ] {
            if let Some(value) = std::env::var_os(var) {
                let root = PathBuf::from(value);
                dirs.extend([
                    root.join("bin"),
                    root.join("lib/windows/x86_64/mingw/shared"),
                ]);
            }
        }
        dirs.push("/opt/slime-desktop/win-prefix/bin".into());
    } else {
        if let Some(paths) = std::env::var_os("LD_LIBRARY_PATH") {
            dirs.extend(std::env::split_paths(&paths).filter(|path| path.is_absolute()));
        }
        if let Some(root) = std::env::var_os("SLIME_ACCESSKIT_DIR") {
            dirs.push(PathBuf::from(root).join("lib"));
        }
        dirs.push("/opt/slime-desktop/prefix/lib".into());
        for package in ["sdl3", "sdl3-ttf"] {
            let Ok(result) = Command::new("pkg-config")
                .args(["--variable=libdir", package])
                .output()
            else {
                continue;
            };
            if result.status.success() {
                dirs.push(String::from_utf8_lossy(&result.stdout).trim().into());
            }
        }
    }
    dirs
}

fn desktop_imports(binary: &Path) -> Result<Vec<String>, String> {
    let tool = find_on_path("llvm-objdump")
        .or_else(|| find_on_path("objdump"))
        .ok_or("packaging ELF or PE executables requires llvm-objdump or objdump")?;
    let output = Command::new(tool)
        .arg("-p")
        .arg(std::path::absolute(binary).map_err(|e| e.to_string())?)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("cannot run objdump: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cannot inspect {}: {}",
            binary.display(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let mut names = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
    {
        if let Some(name) = line.strip_prefix("DLL Name:").map(str::trim) {
            if matches!(
                name.to_ascii_lowercase().as_str(),
                "sdl3.dll" | "sdl3_ttf.dll" | "accesskit.dll" | "libwinpthread-1.dll"
            ) {
                names.push(name.to_owned());
            }
        } else if let Some(name) = line.strip_prefix("NEEDED ").map(str::trim) {
            if (name.starts_with("libSDL3") || name.starts_with("libaccesskit."))
                && Path::new(name).file_name().is_some_and(|base| base == name)
            {
                names.push(name.to_owned());
            }
        }
    }
    Ok(names)
}

pub(super) fn architecture(bytes: &[u8]) -> Option<&'static str> {
    // e_machine (ELF), cputype (Mach-O), or Machine (PE COFF header).
    if bytes.starts_with(b"\x7fELF") {
        return match u16::from_le_bytes(bytes.get(18..20)?.try_into().ok()?) {
            62 => Some("amd64"),
            183 => Some("arm64"),
            3 => Some("i386"),
            _ => None,
        };
    }
    if bytes.starts_with(&[0xcf, 0xfa, 0xed, 0xfe]) {
        return match u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) {
            0x0100_0007 => Some("amd64"),
            0x0100_000c => Some("arm64"),
            _ => None,
        };
    }
    if slime_interop::is_pe_executable(bytes) {
        let offset = u32::from_le_bytes(bytes[60..64].try_into().ok()?) as usize + 4;
        return match u16::from_le_bytes(bytes[offset..offset + 2].try_into().ok()?) {
            0x8664 => Some("amd64"),
            0xaa64 => Some("arm64"),
            0x014c => Some("i386"),
            _ => None,
        };
    }
    None
}

pub(super) fn formats(
    requested: &[PackageFormat],
    path: &Path,
    bytes: &[u8],
) -> Result<Vec<PackageFormat>, String> {
    use PackageFormat::*;
    let compatible: &[PackageFormat] = if slime_interop::is_pe_executable(bytes) {
        &[Nsis]
    } else if bytes.starts_with(b"\x7fELF") || bytes.starts_with(b"#!") {
        &[Deb, AppImage, AppDir]
    } else if bytes.starts_with(&[0xcf, 0xfa, 0xed, 0xfe])
        || bytes.starts_with(&[0xca, 0xfe, 0xba, 0xbe])
    {
        &[App]
    } else {
        return Err(format!(
            "expected a native executable at {}",
            path.display()
        ));
    };
    if requested.is_empty() {
        return Ok(compatible
            .iter()
            .copied()
            .filter(|f| *f != AppDir)
            .collect());
    }
    if let Some(fmt) = requested.iter().find(|fmt| !compatible.contains(fmt)) {
        return Err(format!(
            "{} cannot run in a {} package. Supply a matching --triple or --binary.",
            path.display(),
            fmt.as_str()
        ));
    }
    Ok(requested.to_owned())
}

pub(super) fn resolve(
    includes: &[PathBuf],
    path: &Path,
    bytes: &[u8],
) -> Result<Libraries, String> {
    let windows = slime_interop::is_pe_executable(bytes);
    let linux = bytes.starts_with(b"\x7fELF");
    let mut files = Libraries::new();
    if windows {
        // A bare relative name such as --binary notes.exe has an empty parent.
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        for entry in
            fs::read_dir(parent).map_err(|e| format!("cannot scan {}: {e}", parent.display()))?
        {
            let file = entry.map_err(|e| e.to_string())?.path();
            if file.is_file()
                && file
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
            {
                let name = file
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("invalid DLL name")?;
                files.insert(name.to_owned(), file);
            }
        }
    }
    for file in includes {
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("invalid --include filename")?;
        if !file.is_file() {
            return Err(format!("--include file {} does not exist", file.display()));
        }
        if windows || name.ends_with(".so") || name.contains(".so.") {
            files.insert(name.to_owned(), file.clone());
        }
    }
    if linux || windows {
        let imports = desktop_imports(path)?;
        if !imports.is_empty() {
            let dirs = library_dirs(path, windows);
            for name in imports {
                if files.contains_key(&name) {
                    continue;
                }
                let source = dirs
                    .iter()
                    .map(|dir| dir.join(&name))
                    .find(|file| file.is_file())
                    .ok_or_else(|| {
                        format!(
                            "cannot locate `{name}` required by {}, pass --include PATH/{name}",
                            path.display()
                        )
                    })?;
                files.insert(name, source);
            }
        }
    }
    Ok(files)
}

/// Prefer adjacent <library>.LICENSE files. A package-manager prefix can
/// also provide the original notice in its root or share/licenses directory.
pub(super) fn notices(files: &Libraries) -> Result<String, String> {
    let mut notices = String::new();
    for (name, source) in files {
        if !(name.ends_with(".dylib")
            || name.to_ascii_lowercase().ends_with(".dll")
            || name.ends_with(".so")
            || name.contains(".so."))
        {
            continue;
        }
        let mut candidates = vec![source.with_file_name(format!("{name}.LICENSE"))];
        let parent = source.parent().unwrap_or(Path::new("."));
        if let Some(prefix) = parent
            .parent()
            .filter(|_| parent.ends_with("lib") || parent.ends_with("bin"))
        {
            let package = name
                .trim_start_matches("lib")
                .split('.')
                .next()
                .unwrap_or(name);
            let directory = prefix.join("share/licenses").join(package);
            for title in [
                "LICENSE",
                "LICENSE.txt",
                "LICENSE.TXT",
                "LICENCE.md",
                "COPYING",
                "LGPL-2.1-or-later.txt",
            ] {
                candidates.push(directory.join(title));
                // Homebrew stores notices at the top of each formula's prefix.
                if prefix.join("INSTALL_RECEIPT.json").is_file() {
                    candidates.push(prefix.join(title));
                }
            }
        }
        let mut texts = Vec::new();
        for path in candidates.into_iter().filter(|path| path.is_file()) {
            let text = fs::read_to_string(&path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            super::push_unique(&mut texts, text);
        }
        if texts.is_empty() {
            eprintln!("warning: no license notice for {name}, place {name}.LICENSE beside the library to include it");
            continue;
        }
        notices.push_str(&format!("\n{name}\n\n{}\n", texts.join("\n")));
    }
    Ok(notices)
}
