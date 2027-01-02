use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::emit::CodegenError;

static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

pub fn find_openssl_prefix() -> Option<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(dir) = std::env::var_os("OPENSSL_DIR") {
        candidates.push(PathBuf::from(dir).display().to_string());
    }
    if cfg!(target_os = "windows") {
        for candidate in [r"C:\Program Files\OpenSSL", r"C:\OpenSSL-Win64", r"C:\OpenSSL"] {
            candidates.push(candidate.to_owned());
        }
    }
    for candidate in [
        "/opt/homebrew/opt/openssl@4",
        "/opt/homebrew/opt/openssl",
        "/usr/local/opt/openssl@4",
        "/opt/homebrew/opt/openssl@3",
        "/usr/local/opt/openssl@3",
        "/usr",
    ] {
        candidates.push(candidate.to_owned());
    }
    for candidate in candidates {
        let hdr = Path::new(&candidate).join("include/openssl/ssl.h");
        if hdr.exists() {
            return Some(candidate);
        }
    }
    None
}

pub(super) fn find_lib_recursive(dir: &Path, names: &[&str], depth: usize) -> Option<PathBuf> {
    if depth == 0 || !dir.is_dir() {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let file = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if names.iter().any(|name| file == *name) {
                return Some(path);
            }
        } else if path.is_dir() {
            subdirs.push(path);
        }
    }
    for sub in subdirs {
        if let Some(found) = find_lib_recursive(&sub, names, depth - 1) {
            return Some(found);
        }
    }
    None
}

pub fn find_openssl_libs(prefix: &str) -> Option<(PathBuf, PathBuf)> {
    let root = Path::new(prefix);
    let direct = [
        root.join("lib/VC/x64/MD"),
        root.join("lib/VC/x64/MDd"),
        root.join("lib/VC/x64"),
        root.join("lib"),
        root.join("lib64"),
    ];
    for dir in &direct {
        for (ssl_name, crypto_name) in [
            ("libssl.lib", "libcrypto.lib"),
            ("ssl.lib", "crypto.lib"),
        ] {
            let ssl = dir.join(ssl_name);
            let crypto = dir.join(crypto_name);
            if ssl.is_file() && crypto.is_file() {
                return Some((ssl, crypto));
            }
        }
    }
    for libdir in [root.join("lib"), root.join("lib64")] {
        if let Some(ssl) = find_lib_recursive(&libdir, &["libssl.lib"], 4) {
            if let Some(crypto) = find_lib_recursive(&libdir, &["libcrypto.lib"], 4) {
                return Some((ssl, crypto));
            }
        }
    }
    None
}

pub fn find_sqlite_dir() -> Option<PathBuf> {
    let raw = std::env::var_os("SLIME_SQLITE_DIR")?;
    let dir = PathBuf::from(raw);
    dir.join("sqlite3.h").is_file().then_some(dir)
}

pub(super) fn source_net_ffi_root(exe: &Path, build_root: &Path) -> Option<PathBuf> {
    // A compiler built in a temporary worktree can outlive that worktree.
    // Prefer a checkout whose Cargo `target` directory directly contains the
    // running executable before the path baked into the build, without
    // latching onto an unrelated outer checkout via nested external target dirs.
    exe.ancestors()
        .filter(|ancestor| {
            exe.strip_prefix(ancestor)
                .ok()
                .and_then(|rel| rel.components().next())
                .is_some_and(|first| first.as_os_str() == "target")
        })
        .map(|ancestor| ancestor.join("crates/slime-net/ffi"))
        .chain(std::iter::once(build_root.join("../slime-net/ffi")))
        .find(|root| root.join("Cargo.toml").is_file())
}

pub(super) fn ensure_net_ffi_staticlib(staging: &Path) -> Result<PathBuf, CodegenError> {
    ensure_net_archive(staging, false)
}

pub(super) fn ensure_net_archive(staging: &Path, h3: bool) -> Result<PathBuf, CodegenError> {
    let lib_name = if cfg!(target_os = "windows") {
        "slime_net_ffi.lib"
    } else {
        "libslime_net_ffi.a"
    };
    let sdk_name = match (h3, cfg!(target_os = "windows")) {
        (true, true) => "slime_net_h3_ffi.lib",
        (true, false) => "libslime_net_h3_ffi.a",
        _ => lib_name,
    };
    let exe = std::env::current_exe().map_err(|e| {
        CodegenError::new(format!("cannot locate the running Slime compiler: {e}"))
    })?;
    let data = exe.parent().and_then(Path::parent).map(|prefix| prefix.join("share/slime"));
    if option_env!("SLIME_PACKAGED").is_some() || data.as_ref().is_some_and(|path| path.is_dir()) {
        return data.map(|dir| dir.join("lib").join(sdk_name)).filter(|path| path.is_file()).ok_or_else(|| {
            let expected_path = exe
                .parent()
                .and_then(Path::parent)
                .map(|prefix| prefix.join("share/slime/lib").join(sdk_name))
                .map_or_else(|| format!("<sdk>/share/slime/lib/{sdk_name}"), |p| p.display().to_string());
            CodegenError::new(format!(
                "installed Slime HTTP library is missing (expected `{expected_path}`). Reinstall or re-extract the matching Slime SDK archive (keeping `bin/` and `share/slime/` together), or run pure logic/WASM targets that do not link HTTP."
            ))
        });
    }
    // Only source builds use Cargo. Let it validate fingerprints instead of
    // accepting any preexisting archive from a previous checkout.
    let root = source_net_ffi_root(&exe, Path::new(env!("CARGO_MANIFEST_DIR"))).ok_or_else(|| {
        CodegenError::new("Slime HTTP source library is missing from this checkout")
    })?;
    let target = match std::env::var_os("SLIME_STANDALONE_TARGET_DIR") {
        Some(dir) if Path::new(&dir).is_absolute() => PathBuf::from(dir).join("slime-net-ffi"),
        Some(_) => return Err(CodegenError::new("SLIME_STANDALONE_TARGET_DIR must be absolute")),
        None => root.join("target"),
    };
    let target = if h3 { target.join("h3") } else { target };
    // Cargo may unlink its top-level archive alias even on a warm build.
    // Its own lock ends when Cargo exits, before clang opens that alias.
    // Serialize validation and snapshotting only. Concurrent linkers consume
    // private archives and installed SDKs never need a writable library dir.
    let staging_error = |e| CodegenError::new(format!("cannot stage slime-net-ffi: {e}"));
    fs::create_dir_all(&target).map_err(staging_error)?;
    let guard = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(target.join(".slime-ffi.lock"))
        .map_err(staging_error)?;
    guard.lock().map_err(staging_error)?;
    let lib = target.join("release").join(lib_name);
    let out = Command::new("cargo")
        .current_dir(&root)
        .args(["build", "--offline", "--locked", "--release", "--target-dir"])
        .arg(target)
        .args(if h3 { &["--features", "secure-h3"][..] } else { &[] })
        .output()
        .map_err(|e| CodegenError::new(format!("failed to invoke cargo for slime-net-ffi: {e}")))?;
    if !out.status.success() {
        return Err(CodegenError::new(format!(
            "slime-net-ffi build failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    let private = staging.join(lib_name);
    fs::copy(lib, &private).map_err(staging_error)?;
    Ok(private)
}

pub(super) fn unique_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{}_{}_{}_{}", prefix, std::process::id(), nanos, seq));
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Returns `true` when `triple` targets Windows (falling back to the host OS when empty).
pub fn is_windows_triple(triple: &str) -> bool {
    triple.contains("windows") || (triple.is_empty() && cfg!(target_os = "windows"))
}

pub(super) fn uses_msvc_abi(triple: &str, host_msvc: bool) -> bool {
    if triple.is_empty() {
        host_msvc
    } else {
        is_windows_triple(triple) && triple.contains("msvc")
    }
}

/// AccessKit include and library directories used when linking a native Desktop app.
pub fn find_native_accesskit(is_apple: bool) -> Option<(PathBuf, PathBuf)> {
    let mut ak_candidates: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let Some(dir) = std::env::var_os("SLIME_ACCESSKIT_DIR") {
        let root = PathBuf::from(dir);
        ak_candidates.push((root.join("include"), root.join("lib")));
        if is_apple && cfg!(target_arch = "aarch64") {
            ak_candidates.push((root.join("include"), root.join("lib/macos/arm64/static")));
        }
    }
    if is_apple && cfg!(target_arch = "aarch64") {
        if let Some(home) = std::env::var_os("HOME") {
            let root = PathBuf::from(home).join(".cache/slime-desktop/accesskit-c-0.24.0");
            ak_candidates.push((root.join("include"), root.join("lib/macos/arm64/static")));
        }
    }
    ak_candidates.push((
        PathBuf::from("/opt/slime-desktop/prefix/include"),
        PathBuf::from("/opt/slime-desktop/prefix/lib"),
    ));
    ak_candidates.into_iter().find(|(inc, lib)| {
        inc.join("accesskit.h").is_file()
            && (lib.join("libaccesskit.a").is_file() || lib.join("libaccesskit.so").is_file())
    })
}

pub(super) fn find_windows_accesskit(triple: &str, roots: &[PathBuf]) -> Option<(PathBuf, PathBuf)> {
    let arch_sub = triple
        .starts_with("x86_64-")
        .then_some("lib/windows/x86_64/mingw/shared");
    for root in roots {
        let inc = root.join("include");
        if !inc.join("accesskit.h").is_file() {
            continue;
        }
        let flat_lib = root.join("lib");
        if flat_lib.join("libaccesskit.a").is_file() {
            return Some((inc, flat_lib));
        }
        if let Some(sub) = arch_sub {
            let sub_lib = root.join(sub);
            if sub_lib.join("libaccesskit.a").is_file() {
                return Some((inc, sub_lib));
            }
        }
    }
    None
}

/// Returns `true` when `triple` targets a different CPU architecture, OS, or
/// libc ABI than the host (ignoring vendor differences like `unknown` vs `pc`).
pub fn is_cross_triple(triple: &str) -> bool {
    if triple.is_empty() {
        return false;
    }
    crate::targets::canonical_arch_os_env(triple)
        != crate::targets::canonical_arch_os_env(crate::emit::host_triple())
}

pub(super) fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|dirs| {
        std::env::split_paths(&dirs).any(|dir| {
            let candidate = dir.join(name);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                candidate.is_file()
                    && candidate.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
            }
            #[cfg(not(unix))]
            {
                candidate.is_file()
            }
        })
    })
}

pub(super) fn find_cross_gcc(triple: &str, needs_threads: bool) -> Option<(&'static str, bool)> {
    let (arch, os, env) = crate::targets::canonical_arch_os_env(triple);
    match (arch, os, env) {
        ("aarch64", "linux", "musl") if command_exists("aarch64-linux-musl-gcc") => {
            Some(("aarch64-linux-musl-gcc", true))
        }
        ("x86_64", "linux", "musl") if command_exists("x86_64-linux-musl-gcc") => {
            Some(("x86_64-linux-musl-gcc", true))
        }
        ("aarch64", "linux", "gnu") if command_exists("aarch64-linux-gnu-gcc") => {
            Some(("aarch64-linux-gnu-gcc", true))
        }
        ("x86_64", "linux", "gnu") if command_exists("x86_64-linux-gnu-gcc") => {
            Some(("x86_64-linux-gnu-gcc", true))
        }
        ("riscv64", "linux", "musl") if command_exists("riscv64-linux-musl-gcc") => {
            Some(("riscv64-linux-musl-gcc", true))
        }
        ("riscv64", "linux", "gnu") if command_exists("riscv64-linux-gnu-gcc") => {
            Some(("riscv64-linux-gnu-gcc", true))
        }
        ("riscv32", "linux", "gnu") if command_exists("riscv32-linux-gnu-gcc") => {
            Some(("riscv32-linux-gnu-gcc", true))
        }
        ("arm32", "linux", "musl") if command_exists("arm-linux-musleabihf-gcc") => {
            Some(("arm-linux-musleabihf-gcc", true))
        }
        ("arm32", "linux", "eabihf") if command_exists("arm-linux-gnueabihf-gcc") => {
            Some(("arm-linux-gnueabihf-gcc", true))
        }
        ("x86_64", "windows", "gnu") => {
            if needs_threads && command_exists("x86_64-w64-mingw32-gcc-posix") {
                Some(("x86_64-w64-mingw32-gcc-posix", true))
            } else if command_exists("x86_64-w64-mingw32-gcc") {
                Some(("x86_64-w64-mingw32-gcc", false))
            } else {
                None
            }
        }
        ("aarch64", "windows", "gnu") => {
            if needs_threads && command_exists("aarch64-w64-mingw32-gcc-posix") {
                Some(("aarch64-w64-mingw32-gcc-posix", true))
            } else if command_exists("aarch64-w64-mingw32-gcc") {
                Some(("aarch64-w64-mingw32-gcc", false))
            } else {
                None
            }
        }
        _ => None,
    }
}
