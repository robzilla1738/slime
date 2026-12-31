//! Inspect ELF and PE imports as data. Never run a supplied executable (including via ldd).
//!
//! Resolves transitive non-system runtime libraries (including HarfBuzz, FreeType, Graphite2,
//! PNG, Brotli, bzip2, GLib, and PCRE2 pulled in by `SDL3_ttf` on Linux) while excluding core
//! OS, C/C++ runtime, and display-server/GPU ABI libraries that must come from the host.

use super::{find_on_path, PackageFormat};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) type Libraries = BTreeMap<String, PathBuf>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ParsedObjdump {
    needed: Vec<String>,
    dlls: Vec<String>,
    rpaths: Vec<String>,
    runpaths: Vec<String>,
}

fn multiarch_linux_dirs(arch: Option<&str>) -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("/usr/local/lib")];
    match arch {
        Some("amd64") => dirs.extend([
            PathBuf::from("/usr/lib/x86_64-linux-gnu"),
            PathBuf::from("/lib/x86_64-linux-gnu"),
            PathBuf::from("/usr/lib64"),
        ]),
        Some("arm64") => dirs.extend([
            PathBuf::from("/usr/lib/aarch64-linux-gnu"),
            PathBuf::from("/lib/aarch64-linux-gnu"),
            PathBuf::from("/usr/lib64"),
        ]),
        Some("i386") => dirs.extend([
            PathBuf::from("/usr/lib/i386-linux-gnu"),
            PathBuf::from("/lib/i386-linux-gnu"),
        ]),
        _ => {}
    }
    dirs.extend([PathBuf::from("/usr/lib"), PathBuf::from("/lib")]);
    dirs
}

fn pkg_config_libdirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for package in ["sdl3", "sdl3-ttf", "harfbuzz", "freetype2"] {
        let Ok(result) = Command::new("pkg-config")
            .args(["--variable=libdir", package])
            .output()
        else {
            continue;
        };
        if result.status.success() {
            let trimmed = String::from_utf8_lossy(&result.stdout).trim().to_owned();
            if !trimmed.is_empty() {
                super::push_unique(&mut dirs, PathBuf::from(trimmed));
            }
        }
    }
    dirs
}

fn library_dirs(binary: &Path, windows: bool, arch: Option<&str>) -> Vec<PathBuf> {
    let parent = binary
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut dirs = vec![parent.to_owned()];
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
        dirs.extend(pkg_config_libdirs());
        dirs.extend(multiarch_linux_dirs(arch));
    }
    dirs
}

fn valid_soname(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && !name.chars().any(|c| c.is_control())
        && Path::new(name).file_name().is_some_and(|base| base == name)
}

fn parse_objdump_dynamic(text: &str) -> ParsedObjdump {
    let mut parsed = ParsedObjdump::default();
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix("DLL Name:").map(str::trim) {
            if valid_soname(name) {
                super::push_unique(&mut parsed.dlls, name.to_owned());
            }
        } else if let Some(name) = line.strip_prefix("NEEDED").map(str::trim) {
            if valid_soname(name) {
                super::push_unique(&mut parsed.needed, name.to_owned());
            }
        } else if let Some(raw) = line.strip_prefix("RPATH").map(str::trim) {
            for entry in raw.split(':').filter(|s| !s.is_empty()) {
                super::push_unique(&mut parsed.rpaths, entry.to_owned());
            }
        } else if let Some(raw) = line.strip_prefix("RUNPATH").map(str::trim) {
            for entry in raw.split(':').filter(|s| !s.is_empty()) {
                super::push_unique(&mut parsed.runpaths, entry.to_owned());
            }
        }
    }
    parsed
}

fn expand_origin(entry: &str, origin: &Path) -> PathBuf {
    let origin_str = origin.to_string_lossy();
    let expanded = entry
        .replace("${ORIGIN}", &origin_str)
        .replace("$ORIGIN", &origin_str);
    PathBuf::from(expanded)
}

fn objdump_dynamic(binary: &Path) -> Result<ParsedObjdump, String> {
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
    Ok(parse_objdump_dynamic(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

/// Core OS, C/C++ runtime, display-server, GPU driver, and IPC/audio ABI libraries that must
/// stay supplied by the target Linux host rather than bundled inside an installer payload.
pub(super) fn is_linux_system_lib(name: &str) -> bool {
    const EXACT_PREFIXES: &[&str] = &[
        "ld-linux",
        "ld-musl-",
        "libc.so.",
        "libm.so.",
        "libpthread.so.",
        "libdl.so.",
        "librt.so.",
        "libresolv.so.",
        "libutil.so.",
        "libnsl.so.",
        "libanl.so.",
        "libcrypt.so.",
        "libmvec.so.",
        "libgcc_s.so.",
        "libstdc++.so.",
        "libGL.so.",
        "libGLX.so.",
        "libGLdispatch.so.",
        "libEGL.so.",
        "libGLESv2.so.",
        "libOpenGL.so.",
        "libvulkan.so.",
        "libdrm.so.",
        "libgbm.so.",
        "libwayland-",
        "libX11",
        "libxcb",
        "libXext.so.",
        "libXau.so.",
        "libXdmcp.so.",
        "libXcursor.so.",
        "libXfixes.so.",
        "libXi.so.",
        "libXrandr.so.",
        "libXrender.so.",
        "libXss.so.",
        "libXtst.so.",
        "libXinerama.so.",
        "libXdamage.so.",
        "libXcomposite.so.",
        "libxkbcommon",
        "libdbus-1.so.",
        "libsystemd.so.",
        "libudev.so.",
        "libasound.so.",
        "libpulse",
        "libpipewire",
        "libjack.so.",
        "libsndio.so.",
        "libnss_",
    ];
    EXACT_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// Windows OS and API-set DLLs provided inbox by supported Windows desktop hosts.
/// Deliberately excludes non-inbox DirectX helper DLLs (`d3dx9_*.dll`), arbitrary `mf*.dll`
/// third-party libraries, and redistributable runtimes (`vcruntime*.dll`, `msvcp*.dll`).
pub(super) fn is_windows_system_dll(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("api-ms-win-") || lower.starts_with("ext-ms-win-") {
        return true;
    }
    matches!(
        lower.as_str(),
        "kernel32.dll"
            | "kernelbase.dll"
            | "ntdll.dll"
            | "user32.dll"
            | "gdi32.dll"
            | "advapi32.dll"
            | "shell32.dll"
            | "ole32.dll"
            | "oleaut32.dll"
            | "combase.dll"
            | "comdlg32.dll"
            | "comctl32.dll"
            | "winmm.dll"
            | "ws2_32.dll"
            | "msvcrt.dll"
            | "ucrtbase.dll"
            | "imm32.dll"
            | "setupapi.dll"
            | "version.dll"
            | "cfgmgr32.dll"
            | "d3d9.dll"
            | "d3d10.dll"
            | "d3d10_1.dll"
            | "d3d11.dll"
            | "d3d12.dll"
            | "d3dcompiler_47.dll"
            | "dxgi.dll"
            | "opengl32.dll"
            | "dwmapi.dll"
            | "uxtheme.dll"
            | "shlwapi.dll"
            | "shcore.dll"
            | "bcrypt.dll"
            | "crypt32.dll"
            | "secur32.dll"
            | "rpcrt4.dll"
            | "powrprof.dll"
            | "oleacc.dll"
            | "uiautomationcore.dll"
            | "winspool.drv"
            | "hid.dll"
            | "iphlpapi.dll"
            | "dbghelp.dll"
            | "usp10.dll"
            | "dwrite.dll"
            | "d2d1.dll"
            | "normaliz.dll"
            | "netapi32.dll"
            | "psapi.dll"
            | "propsys.dll"
            | "pdh.dll"
            | "wintrust.dll"
            | "userenv.dll"
            | "wtsapi32.dll"
            | "avrt.dll"
            | "gdiplus.dll"
            | "winhttp.dll"
            | "wininet.dll"
            | "mf.dll"
            | "mfplat.dll"
            | "mfreadwrite.dll"
            | "mfcore.dll"
            | "mferror.dll"
            | "mfsensorgroup.dll"
    )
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

fn build_search_dirs(
    origin: &Path,
    rpaths: &[String],
    inherited_rpaths: &[PathBuf],
    runpaths: &[String],
    base_dirs: &[PathBuf],
    windows: bool,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if !windows {
        // ELF ld.so(8) precedence: DT_RPATH (only when DT_RUNPATH is absent), LD_LIBRARY_PATH,
        // DT_RUNPATH, then system/default search paths.
        if runpaths.is_empty() {
            for entry in rpaths {
                dirs.push(expand_origin(entry, origin));
            }
            for dir in inherited_rpaths {
                dirs.push(dir.clone());
            }
        }
        if let Some(paths) = std::env::var_os("LD_LIBRARY_PATH") {
            dirs.extend(std::env::split_paths(&paths).filter(|path| path.is_absolute()));
        }
        for entry in runpaths {
            dirs.push(expand_origin(entry, origin));
        }
    }
    for d in base_dirs {
        dirs.push(d.clone());
    }
    dirs
}

fn find_library_in_order(
    name: &str,
    origin: &Path,
    rpaths: &[String],
    inherited_rpaths: &[PathBuf],
    runpaths: &[String],
    base_dirs: &[PathBuf],
    windows: bool,
) -> Option<PathBuf> {
    let dirs = build_search_dirs(origin, rpaths, inherited_rpaths, runpaths, base_dirs, windows);
    if windows {
        let lower = name.to_ascii_lowercase();
        for dir in dirs {
            let direct = dir.join(name);
            if direct.is_file() {
                return Some(direct);
            }
            if let Ok(rd) = fs::read_dir(&dir) {
                for entry in rd.flatten() {
                    let candidate = entry.path();
                    if candidate.is_file()
                        && candidate
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.eq_ignore_ascii_case(&lower))
                    {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    } else {
        dirs.into_iter().map(|dir| dir.join(name)).find(|p| p.is_file())
    }
}

pub(super) fn resolve(
    includes: &[PathBuf],
    path: &Path,
    bytes: &[u8],
) -> Result<Libraries, String> {
    let windows = slime_interop::is_pe_executable(bytes);
    let linux = bytes.starts_with(b"\x7fELF");
    let arch = architecture(bytes);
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
    if !(linux || windows) {
        return Ok(files);
    }

    let base_dirs = library_dirs(path, windows, arch);
    let mut visited = BTreeSet::new();
    let mut queue: VecDeque<(PathBuf, Vec<PathBuf>)> = VecDeque::new();
    queue.push_back((path.to_owned(), Vec::new()));
    for staged in files.values() {
        queue.push_back((staged.clone(), Vec::new()));
    }
    let mut seen_case = BTreeSet::new();
    for key in files.keys() {
        seen_case.insert(if windows {
            key.to_ascii_lowercase()
        } else {
            key.clone()
        });
    }

    while let Some((current, inherited_rpaths)) = queue.pop_front() {
        let canonical = fs::canonicalize(&current).unwrap_or_else(|_| current.clone());
        if !visited.insert(canonical.clone()) {
            continue;
        }
        let dyn_info = objdump_dynamic(&canonical)?;
        let origin = canonical
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let next_inherited = if !windows && dyn_info.runpaths.is_empty() {
            let mut merged: Vec<PathBuf> = dyn_info
                .rpaths
                .iter()
                .map(|r| expand_origin(r, origin))
                .collect();
            for p in &inherited_rpaths {
                super::push_unique(&mut merged, p.clone());
            }
            merged
        } else {
            inherited_rpaths.clone()
        };
        let deps = if windows {
            &dyn_info.dlls
        } else {
            &dyn_info.needed
        };
        for name in deps {
            let skip = if windows {
                is_windows_system_dll(name)
            } else {
                is_linux_system_lib(name)
            };
            if skip {
                continue;
            }
            let dedup = if windows {
                name.to_ascii_lowercase()
            } else {
                name.clone()
            };
            if seen_case.contains(&dedup) {
                continue;
            }
            let source = find_library_in_order(
                name,
                origin,
                &dyn_info.rpaths,
                &inherited_rpaths,
                &dyn_info.runpaths,
                &base_dirs,
                windows,
            )
            .ok_or_else(|| {
                format!(
                    "cannot locate `{name}` required by {}, pass --include PATH/{name}",
                    current.display()
                )
            })?;
            seen_case.insert(dedup);
            files.insert(name.clone(), source.clone());
            queue.push_back((source, next_inherited.clone()));
        }
    }
    Ok(files)
}

/// Returns conservative Debian `Depends:` entries for an ELF binary.
#[allow(dead_code)]
pub(super) fn debian_depends(bytes: &[u8]) -> Vec<&'static str> {
    if bytes.starts_with(b"\x7fELF") {
        vec!["libc6"]
    } else {
        Vec::new()
    }
}

fn debian_doc_candidates(doc_root: &Path, name: &str, package: &str) -> Vec<PathBuf> {
    let soname_stem = name
        .split(".so")
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    let mapped: Option<&[&str]> = match soname_stem.as_str() {
        "libglib-2.0" => Some(&["libglib2.0-0t64", "libglib2.0-0"]),
        "libharfbuzz" => Some(&["libharfbuzz0b"]),
        "libfreetype" => Some(&["libfreetype6"]),
        "libpng16" => Some(&["libpng16-16t64", "libpng16-16"]),
        "libgraphite2" => Some(&["libgraphite2-3"]),
        "libpcre2-8" => Some(&["libpcre2-8-0"]),
        "libbrotlidec" | "libbrotlicommon" => Some(&["libbrotli1"]),
        "libbz2" => Some(&["libbz2-1.0"]),
        "libfribidi" => Some(&["libfribidi0"]),
        "libz" => Some(&["zlib1g"]),
        "libdecor-0" => Some(&["libdecor-0-0"]),
        "libsdl3" => Some(&["libsdl3-0"]),
        "libsdl3_ttf" => Some(&["libsdl3-ttf-0"]),
        _ => None,
    };
    if let Some(pkgs) = mapped {
        return pkgs
            .iter()
            .map(|pkg| doc_root.join(pkg).join("copyright"))
            .collect();
    }
    let abi_major = name
        .split_once(".so.")
        .map(|(_, rest)| rest.split('.').next().unwrap_or(rest));
    let mut exact = vec![soname_stem.clone(), package.to_owned()];
    if let Some(maj) = abi_major {
        for cand in [
            format!("{soname_stem}{maj}"),
            format!("{soname_stem}{maj}t64"),
            format!("{soname_stem}-{maj}"),
            format!("{soname_stem}-{maj}t64"),
            format!("{soname_stem}{maj}b"),
        ] {
            super::push_unique(&mut exact, cand);
        }
    }
    exact
        .into_iter()
        .map(|pkg| doc_root.join(pkg).join("copyright"))
        .collect()
}

fn find_license_files(source: &Path, name: &str) -> Vec<PathBuf> {
    const TITLES: &[&str] = &[
        "LICENSE",
        "LICENSE.txt",
        "LICENSE.TXT",
        "LICENSE.md",
        "LICENSE-MIT",
        "LICENSE-APACHE",
        "LICENCE",
        "LICENCE.md",
        "COPYING",
        "COPYING.LESSER",
        "COPYING.LIB",
        "COPYRIGHT",
        "NOTICE",
        "NOTICE.txt",
        "LGPL-2.1-or-later.txt",
        "FTL.TXT",
        "OFL.txt",
    ];
    let mut candidates = vec![source.with_file_name(format!("{name}.LICENSE"))];
    // Canonicalize symlinks (e.g. /opt/homebrew/lib/libSDL3.0.dylib -> ../Cellar/sdl3/...).
    let canonical = fs::canonicalize(source).unwrap_or_else(|_| source.to_owned());
    if canonical != source {
        candidates.push(canonical.with_file_name(format!("{name}.LICENSE")));
    }
    let parent = canonical.parent().unwrap_or(Path::new("."));
    let package = name
        .trim_start_matches("lib")
        .split(['.', '-'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    let base_prefixes = [
        package.clone(),
        name.split('.').next().unwrap_or(name).to_ascii_lowercase(),
    ];

    if let Some(prefix) = parent
        .parent()
        .filter(|_| parent.ends_with("lib") || parent.ends_with("bin"))
    {
        // Only trust top-level LICENSE/COPYING inside a formula-local Cellar/prefix directory.
        let is_brew_formula = prefix.join("INSTALL_RECEIPT.json").is_file();
        if is_brew_formula {
            for title in TITLES {
                candidates.push(prefix.join(title));
            }
        }
        let share_licenses = prefix.join("share/licenses");
        for pkg_name in &base_prefixes {
            let dir = share_licenses.join(pkg_name);
            for title in TITLES {
                candidates.push(dir.join(title));
            }
        }
        let share_doc = prefix.join("share/doc");
        for pkg_name in &base_prefixes {
            candidates.push(share_doc.join(pkg_name).join("copyright"));
        }
    }

    // Only consult Linux `/usr/share/doc` for ELF shared libraries on Linux hosts.
    let is_linux_so = cfg!(target_os = "linux") && (name.ends_with(".so") || name.contains(".so."));
    if is_linux_so {
        let doc_root = Path::new("/usr/share/doc");
        if doc_root.is_dir() {
            candidates.extend(debian_doc_candidates(doc_root, name, &package));
        }
    }

    candidates
}

/// Prefer adjacent `<library>.LICENSE` files. Canonicalizes symlinks so Homebrew Cellar
/// prefixes and Debian `/usr/share/doc/<pkg>/copyright` files resolve to the right notice.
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
        let mut texts = Vec::new();
        for path in find_license_files(source, name)
            .into_iter()
            .filter(|path| path.is_file())
        {
            let text = fs::read_to_string(&path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            super::push_unique(&mut texts, text);
            if path.file_name().is_some_and(|n| n == format!("{name}.LICENSE").as_str() || n == "copyright") {
                break;
            }
        }
        if texts.is_empty() {
            eprintln!("warning: no license notice for {name}, place {name}.LICENSE beside the library to include it");
            continue;
        }
        notices.push_str(&format!("\n{name}\n\n{}\n", texts.join("\n")));
    }
    Ok(notices)
}

/// Returns bundled library names for which no license notice file could be located.
#[allow(dead_code)]
pub(super) fn missing_licenses(files: &Libraries) -> Vec<String> {
    let mut missing = Vec::new();
    for (name, source) in files {
        if !(name.ends_with(".dylib")
            || name.to_ascii_lowercase().ends_with(".dll")
            || name.ends_with(".so")
            || name.contains(".so."))
        {
            continue;
        }
        if !find_license_files(source, name).iter().any(|p| p.is_file()) {
            missing.push(name.clone());
        }
    }
    missing
}

/// Collects project-level license notices from `project_dir` (falling back to an enclosing
/// workspace root containing both `Cargo.toml` and `LICENSE`), plus all bundled library notices.
pub(super) fn notices_with_project(
    files: &Libraries,
    project_dir: Option<&Path>,
) -> Result<String, String> {
    let mut out = String::new();
    if let Some(dir) = project_dir {
        let mut found = false;
        for name in ["LICENSE", "LICENSE.txt", "LICENSE.md", "COPYING", "NOTICE"] {
            let p = dir.join(name);
            if p.is_file() {
                let text = fs::read_to_string(&p)
                    .map_err(|e| format!("cannot read {}: {e}", p.display()))?;
                out.push_str(&format!("\nApplication ({name})\n\n{text}\n"));
                found = true;
                break;
            }
        }
        if !found {
            let abs = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
            let mut cur = abs.parent();
            for _ in 0..5 {
                let Some(ancestor) = cur else { break };
                if ancestor.join("Cargo.toml").is_file() && ancestor.join("LICENSE").is_file() {
                    let text = fs::read_to_string(ancestor.join("LICENSE"))
                        .map_err(|e| format!("cannot read {}: {e}", ancestor.join("LICENSE").display()))?;
                    out.push_str(&format!("\nSlime License (MIT)\n\n{text}\n"));
                    break;
                }
                cur = ancestor.parent();
            }
        }
    }
    out.push_str(&notices(files)?);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_elf_and_pe_objdump_headers_and_filters_system_libs() {
        let elf_dump = r#"
Dynamic Section:
  NEEDED               libSDL3.so.0
  NEEDED               libSDL3_ttf.so.0
  NEEDED               libharfbuzz.so.0
  NEEDED               libm.so.6
  NEEDED               libc.so.6
  RPATH                $ORIGIN/../lib:/opt/slime-desktop/prefix/lib
  RUNPATH              ${ORIGIN}/lib
  NEEDED               ../escape.so
"#;
        let parsed = parse_objdump_dynamic(elf_dump);
        assert_eq!(
            parsed.needed,
            vec!["libSDL3.so.0", "libSDL3_ttf.so.0", "libharfbuzz.so.0", "libm.so.6", "libc.so.6"]
        );
        assert_eq!(parsed.rpaths, vec!["$ORIGIN/../lib", "/opt/slime-desktop/prefix/lib"]);
        assert_eq!(parsed.runpaths, vec!["${ORIGIN}/lib"]);
        assert_eq!(
            expand_origin("$ORIGIN/../lib", Path::new("/tmp/app/bin")),
            PathBuf::from("/tmp/app/bin/../lib")
        );
        assert!(is_linux_system_lib("libc.so.6"));
        assert!(is_linux_system_lib("libm.so.6"));
        assert!(is_linux_system_lib("libGL.so.1"));
        assert!(is_linux_system_lib("libwayland-client.so.0"));
        assert!(is_linux_system_lib("libX11.so.6"));
        assert!(!is_linux_system_lib("libSDL3.so.0"));
        assert!(!is_linux_system_lib("libSDL3_ttf.so.0"));
        assert!(!is_linux_system_lib("libharfbuzz.so.0"));
        assert!(!is_linux_system_lib("libfreetype.so.6"));
        assert!(!is_linux_system_lib("libgraphite2.so.3"));
        assert!(!is_linux_system_lib("libbrotlidec.so.1"));
        assert!(!is_linux_system_lib("libbrotlicommon.so.1"));
        assert!(!is_linux_system_lib("libaccesskit.so"));

        let pe_dump = "\tDLL Name: SDL3.dll\n\tDLL Name: SDL3_ttf.dll\n\tDLL Name: KERNEL32.dll\n\tDLL Name: d3d11.dll\n\tDLL Name: mfplat.dll\n\tDLL Name: mflib.dll\n\tDLL Name: d3dx9_43.dll\n\tDLL Name: vcruntime140.dll\n\tDLL Name: api-ms-win-crt-runtime-l1-1-0.dll\n\tDLL Name: libharfbuzz-0.dll\n";
        let pe = parse_objdump_dynamic(pe_dump);
        let non_sys: Vec<&str> = pe
            .dlls
            .iter()
            .map(String::as_str)
            .filter(|n| !is_windows_system_dll(n))
            .collect();
        assert_eq!(
            non_sys,
            vec!["SDL3.dll", "SDL3_ttf.dll", "mflib.dll", "d3dx9_43.dll", "vcruntime140.dll", "libharfbuzz-0.dll"]
        );

        let rpath_dirs = build_search_dirs(
            Path::new("/app/bin"),
            &["$ORIGIN/../rlib".to_owned()],
            &[PathBuf::from("/app/root-rpath")],
            &[],
            &[PathBuf::from("/usr/lib/x86_64-linux-gnu")],
            false,
        );
        assert_eq!(rpath_dirs[0], PathBuf::from("/app/bin/../rlib"));
        assert_eq!(rpath_dirs[1], PathBuf::from("/app/root-rpath"));

        let runpath_dirs = build_search_dirs(
            Path::new("/app/bin"),
            &["$ORIGIN/../ignored-rpath".to_owned()],
            &[PathBuf::from("/app/ignored-root-rpath")],
            &["$ORIGIN/../custom-runpath".to_owned()],
            &[PathBuf::from("/usr/lib/x86_64-linux-gnu")],
            false,
        );
        let rp_idx = runpath_dirs.iter().position(|p| p == &PathBuf::from("/app/bin/../custom-runpath")).expect("runpath present");
        let sys_idx = runpath_dirs.iter().position(|p| p == &PathBuf::from("/usr/lib/x86_64-linux-gnu")).expect("sys dir present");
        assert!(rp_idx < sys_idx, "DT_RUNPATH must precede system base_dirs");
        assert!(!runpath_dirs.contains(&PathBuf::from("/app/ignored-root-rpath")));
    }

    #[test]
    fn windows_system_dll_accepts_accesskit_inbox_imports() {
        for dll in [
            "combase.dll",
            "COMBASE.dll",
            "kernel32.dll",
            "ntdll.dll",
            "oleaut32.dll",
            "uiautomationcore.dll",
            "user32.dll",
            "msvcrt.dll",
            "api-ms-win-core-synch-l1-2-0.dll",
        ] {
            assert!(is_windows_system_dll(dll), "expected inbox system DLL: {dll}");
        }
        assert!(!is_windows_system_dll("accesskit.dll"));
    }

    #[test]
    fn debian_doc_candidates_avoid_unrelated_siblings_and_find_glib() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = std::env::temp_dir().join(format!("slime_deb_doc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        for pkg in ["libz3-4", "libzmq5", "libzstd1", "zlib1g", "libglib2.0-0t64", "libglib2.0-dev"] {
            fs::create_dir_all(tmp.join(pkg))?;
            fs::write(tmp.join(pkg).join("copyright"), format!("{pkg} license"))?;
        }
        let z_hits = debian_doc_candidates(&tmp, "libz.so.1", "z");
        assert!(z_hits.contains(&tmp.join("zlib1g/copyright")), "{z_hits:?}");
        for bad in ["libz3-4/copyright", "libzmq5/copyright", "libzstd1/copyright"] {
            assert!(!z_hits.contains(&tmp.join(bad)), "unexpected sibling match {bad} in {z_hits:?}");
        }
        let glib_hits = debian_doc_candidates(&tmp, "libglib-2.0.so.0", "glib");
        assert!(glib_hits.contains(&tmp.join("libglib2.0-0t64/copyright")), "{glib_hits:?}");
        assert!(!glib_hits.contains(&tmp.join("libglib2.0-dev/copyright")), "{glib_hits:?}");
        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }

    #[test]
    fn canonical_brew_notice_avoids_wrong_shared_prefix_license() -> Result<(), Box<dyn std::error::Error>> {
        #[cfg(unix)]
        {
            let tmp = std::env::temp_dir().join(format!("slime_dep_notice_{}", std::process::id()));
            let _ = fs::remove_dir_all(&tmp);
            let shared_lib = tmp.join("prefix/lib");
            let cellar_lib = tmp.join("prefix/Cellar/harfbuzz/1.0/lib");
            fs::create_dir_all(&shared_lib)?;
            fs::create_dir_all(&cellar_lib)?;
            fs::write(tmp.join("prefix/LICENSE.txt"), "WRONG SHARED LICENSE")?;
            fs::write(tmp.join("prefix/Cellar/harfbuzz/1.0/INSTALL_RECEIPT.json"), "{}")?;
            fs::write(tmp.join("prefix/Cellar/harfbuzz/1.0/COPYING"), "REAL HARFBUZZ MIT")?;
            let real_dylib = cellar_lib.join("libharfbuzz.0.dylib");
            fs::write(&real_dylib, b"fake")?;
            let link = shared_lib.join("libharfbuzz.0.dylib");
            std::os::unix::fs::symlink(&real_dylib, &link)?;
            let mut libs = Libraries::new();
            libs.insert("libharfbuzz.0.dylib".to_owned(), link);
            let text = notices(&libs)?;
            assert!(text.contains("REAL HARFBUZZ MIT"), "{text}");
            assert!(!text.contains("WRONG SHARED LICENSE"), "{text}");
            let _ = fs::remove_dir_all(&tmp);
        }
        Ok(())
    }
}
