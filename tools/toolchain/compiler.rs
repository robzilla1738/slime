//! Shared by the LLVM driver and header importer. Keep the driver name intact:
//! clang++ and clang may point to the same binary but select different modes.
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

const TOOLS: &[&str] = &[
    "clang", "clang++", "llvm-ar", "llvm-lib", "wasm-ld", "ld", "ld64.lld", "ld.lld", "lld-link",
    "opt",
];

/// Only an unbundled install may use the host toolchain. A dangling symlink
/// counts as an attempted installation, as does an empty explicit override.
pub fn bundled_root() -> Result<Option<PathBuf>, String> {
    let root = match env::var_os("SLIME_CLANG_ROOT") {
        Some(value) => {
            let root = PathBuf::from(value);
            if !root.is_absolute() {
                return Err("SLIME_CLANG_ROOT must be an absolute compiler bundle path".into());
            }
            root
        }
        None => {
            // macOS can report the caller's symlink. Resolve the installing
            // executable only. Keep Clang's argv[0] for C++ driver selection.
            let exe = env::current_exe()
                .and_then(|path| path.canonicalize())
                .map_err(|e| format!("locate Slime installation: {e}"))?;
            let Some(prefix) = exe.parent().and_then(Path::parent) else {
                return Ok(None);
            };
            let root = prefix.join("libexec/slime/llvm");
            match root.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if prefix.join("bin/slime-cc").symlink_metadata().is_ok()
                        || prefix.join("clang.sha256").symlink_metadata().is_ok()
                    {
                        return Err(format!(
                            "incomplete Slime compiler bundle: missing {}",
                            root.display()
                        ));
                    }
                    return Ok(None);
                }
                Err(e) => return Err(format!("inspect compiler bundle {}: {e}", root.display())),
                Ok(_) if !prefix.join("bin/slime-cc").is_file() => {
                    return Err("incomplete Slime compiler bundle: missing bin/slime-cc".into());
                }
                Ok(_) => root,
            }
        }
    };
    let invalid = |name: &Path| {
        format!(
            "incomplete Slime compiler bundle at {}: missing or invalid {}",
            root.display(),
            name.display()
        )
    };
    let canonical = root.canonicalize().map_err(|_| invalid(&root))?;
    let marker = Path::new("slime-clang-v1");
    let inventory = std::fs::read_to_string(canonical.join(marker)).map_err(|_| invalid(marker))?;
    let libraries = inventory.lines().filter_map(|line| {
        let (_, name) = line.split_once("  ")?;
        let is_lib = if cfg!(target_os = "macos") {
            name.ends_with(".dylib")
        } else {
            name.starts_with("lib/") && (name.ends_with(".so") || name.contains(".so."))
        };
        (is_lib || name.starts_with("licenses/")).then(|| PathBuf::from(name))
    });
    if !libraries.clone().any(|p| {
        p.starts_with("lib")
            && p.file_name()
                .is_some_and(|v| v.to_string_lossy().starts_with("libLLVM."))
    }) {
        return Err(invalid(marker));
    }
    let platform_files: &[&str] = if cfg!(target_os = "macos") {
        &[
            "lib/clang/23/lib/darwin/libclang_rt.osx.a",
            "include/c++/v1/vector",
            "lib/libLTO.dylib",
        ]
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        &["lib/clang/23/lib/linux/libclang_rt.builtins-x86_64.a"]
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        &["lib/clang/23/lib/linux/libclang_rt.builtins-aarch64.a"]
    } else {
        &[]
    };
    if cfg!(target_os = "linux")
        && !libraries.clone().any(|p| {
            p.starts_with("lib")
                && p.file_name()
                    .is_some_and(|v| v.to_string_lossy().starts_with("libLTO."))
        })
    {
        return Err(invalid(marker));
    }
    for entry in TOOLS
        .iter()
        .map(|name| Path::new("bin").join(name))
        .chain(
            [
                "slime-clang-v1",
                "lib/clang/23/include/stddef.h",
                "include/slime-portable/inttypes.h",
                "licenses/llvm.txt",
                "licenses/lld.txt",
                "licenses/llvm-support.txt",
                "licenses/CHANGES.txt",
                "slime-abi/slime_abi_v1.c",
                "slime-abi/slime_abi_v1.h",
            ]
            .into_iter()
            .chain(platform_files.iter().copied())
            .map(PathBuf::from),
        )
        .chain(libraries)
    {
        let path = canonical.join(&entry);
        let meta = path.metadata().map_err(|_| invalid(&entry))?;
        if !meta.is_file()
            || meta.len() == 0
            || !path.canonicalize().is_ok_and(|p| p.starts_with(&canonical))
        {
            return Err(invalid(&entry));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if entry.starts_with("bin") && meta.permissions().mode() & 0o111 == 0 {
                return Err(invalid(&entry));
            }
        }
    }
    Ok(Some(canonical))
}

/// Resolve only Slime's compiler tools. Do not change PATH for user programs.
pub fn command(tool: &str) -> Result<Command, String> {
    let Some(root) = bundled_root()? else {
        return Ok(Command::new(tool));
    };
    bundled_command(&root, tool)
}

pub fn bundled_command(root: &Path, tool: &str) -> Result<Command, String> {
    let bin = root.join("bin");
    let tool = match tool {
        "cc" => "clang",
        "ar" => "llvm-ar",
        other if TOOLS.contains(&other) => other,
        other => return Err(format!("unsupported bundled compiler tool {other}")),
    };
    let mut command = Command::new(bin.join(tool));
    if matches!(tool, "clang" | "clang++") {
        command.arg("--no-default-config").arg("-B").arg(bin);
    }
    #[cfg(target_os = "linux")]
    {
        let lib = root.join("lib");
        let value = match env::var_os("LD_LIBRARY_PATH") {
            Some(existing) if !existing.is_empty() => {
                let mut joined = lib.into_os_string();
                joined.push(":");
                joined.push(existing);
                joined
            }
            _ => lib.into_os_string(),
        };
        command.env("LD_LIBRARY_PATH", value);
    }
    Ok(command)
}
