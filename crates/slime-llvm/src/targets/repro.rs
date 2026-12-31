//! Reproducible compilation, linking, environment sanitization, and leak checks.
//! Ensures no wall clock, staging path, hostname, or username enters unsigned outputs.

use std::path::Path;

use super::{AbiEnv, LinkMode, Os, TargetDescriptor};

/// Virtual build root substituted for all private staging directories.
pub const REPRO_SOURCE_PREFIX: &str = "/slime-build";

/// Compiler flags preventing build-path and compiler-version leaks into objects.
pub fn repro_c_flags(staging_dir: &Path, debug: bool) -> Vec<String> {
    let prefix = staging_dir.display();
    let mut flags = vec![
        "-fno-ident".to_owned(),
        format!("-ffile-prefix-map={prefix}={REPRO_SOURCE_PREFIX}"),
    ];
    if debug {
        flags.push(format!("-fdebug-prefix-map={prefix}={REPRO_SOURCE_PREFIX}"));
    }
    flags
}

/// Deterministic link flags and static/dynamic mode selection for `desc`.
pub fn repro_link_flags(
    desc: &TargetDescriptor,
    mode: LinkMode,
    release: bool,
    debug: bool,
) -> Vec<String> {
    let mut flags = Vec::new();
    match desc.os {
        Os::Linux | Os::Freebsd | Os::Android => {
            flags.push("-Wl,--build-id=none".to_owned());
            if mode == LinkMode::Static && desc.supports_static_exe {
                flags.push("-static".to_owned());
            }
        }
        Os::Windows => {
            if desc.env == AbiEnv::Msvc {
                flags.push("-Wl,/Brepro".to_owned());
            } else {
                flags.push("-Wl,--no-insert-timestamp".to_owned());
                if mode == LinkMode::Static && desc.supports_static_exe {
                    flags.push("-static".to_owned());
                }
            }
        }
        Os::Macos | Os::Ios => {
            if release && !debug {
                // Drop N_OSO entries referencing private staging directories.
                // Keep LC_UUID: modern macOS dyld refuses executables without one,
                // and ld64 derives it deterministically from the linked output.
                flags.push("-Wl,-S".to_owned());
            }
        }
        Os::Browser | Os::Wasi | Os::None => {}
    }
    flags
}

/// Environment overrides stripping locale, timezone, archive date, and clock
/// variability from external compiler/linker/archiver subprocesses.
pub fn sanitize_env_for_repro() -> [(&'static str, &'static str); 4] {
    [
        ("ZERO_AR_DATE", "1"),
        ("LC_ALL", "C"),
        ("TZ", "UTC"),
        ("SOURCE_DATE_EPOCH", "0"),
    ]
}

/// Scans an unsigned binary payload for forbidden host/path/user/temp tokens.
/// Returns all matched tokens in input order (empty means clean).
pub fn check_path_leak(bytes: &[u8], forbidden_tokens: &[&str]) -> Vec<String> {
    forbidden_tokens
        .iter()
        .filter(|tok| !tok.is_empty() && contains_subslice(bytes, tok.as_bytes()))
        .map(|tok| (*tok).to_owned())
        .collect()
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Parses `otool -l` output into `(lc_rpaths, has_at_rpath_dep)`.
fn parse_macho_rpaths_and_at_rpath_dep(otool_stdout: &str) -> (Vec<String>, bool) {
    #[derive(Clone, Copy)]
    enum LoadCmd {
        Other,
        Rpath,
        Dylib,
    }
    let mut cmd = LoadCmd::Other;
    let mut rpaths = Vec::new();
    let mut has_at_rpath_dep = false;
    for line in otool_stdout.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix("cmd ") {
            cmd = match name.trim() {
                "LC_RPATH" => LoadCmd::Rpath,
                "LC_LOAD_DYLIB"
                | "LC_LOAD_WEAK_DYLIB"
                | "LC_REEXPORT_DYLIB"
                | "LC_LAZY_LOAD_DYLIB"
                | "LC_LOAD_UPWARD_DYLIB" => LoadCmd::Dylib,
                _ => LoadCmd::Other,
            };
            continue;
        }
        match cmd {
            LoadCmd::Rpath => {
                if let Some(rest) = trimmed.strip_prefix("path ") {
                    let value = rest
                        .rsplit_once(" (offset ")
                        .map_or(rest, |(v, _)| v)
                        .trim();
                    if !value.is_empty() && !rpaths.iter().any(|existing| existing == value) {
                        rpaths.push(value.to_owned());
                    }
                }
            }
            LoadCmd::Dylib => {
                if let Some(rest) = trimmed.strip_prefix("name ") {
                    let value = rest
                        .rsplit_once(" (offset ")
                        .map_or(rest, |(v, _)| v)
                        .trim();
                    if value.starts_with("@rpath/") {
                        has_at_rpath_dep = true;
                    }
                }
            }
            LoadCmd::Other => {}
        }
    }
    (rpaths, has_at_rpath_dep)
}

/// Removes unused absolute non-system `LC_RPATH` entries (such as conda-forge
/// toolchain `<prefix>/bin/../lib` defaults) from a macOS Mach-O executable
/// when zero load commands reference `@rpath/`, then re-applies a deterministic
/// ad-hoc signature so arm64 execution and unsigned rebuild hashes stay clean.
pub(crate) fn strip_unused_macos_rpaths(path: &Path) -> Result<(), String> {
    use std::process::Command;

    let otool_bin = Path::new("/usr/bin/otool");
    let int_bin = Path::new("/usr/bin/install_name_tool");
    if !otool_bin.is_file() || !int_bin.is_file() {
        return Ok(());
    }
    let otool = Command::new(otool_bin)
        .envs(sanitize_env_for_repro())
        .args(["-l"])
        .arg(path)
        .output()
        .map_err(|e| format!("failed to invoke `/usr/bin/otool` on `{}`: {e}", path.display()))?;
    if !otool.status.success() {
        return Err(format!(
            "`/usr/bin/otool -l` failed on `{}` ({}): {}",
            path.display(),
            otool.status,
            String::from_utf8_lossy(&otool.stderr).trim()
        ));
    }
    let (rpaths, has_at_rpath_dep) =
        parse_macho_rpaths_and_at_rpath_dep(&String::from_utf8_lossy(&otool.stdout));
    if has_at_rpath_dep {
        return Ok(());
    }
    let unused: Vec<String> = rpaths
        .into_iter()
        .filter(|r| {
            r.starts_with('/') && !r.starts_with("/usr/lib") && !r.starts_with("/System/Library/")
        })
        .collect();
    if unused.is_empty() {
        return Ok(());
    }
    let mut cmd = Command::new(int_bin);
    cmd.envs(sanitize_env_for_repro());
    for rpath in &unused {
        cmd.arg("-delete_rpath").arg(rpath);
    }
    cmd.arg(path);
    let out = cmd.output().map_err(|e| {
        format!(
            "failed to invoke `/usr/bin/install_name_tool` on `{}`: {e}",
            path.display()
        )
    })?;
    if !out.status.success() {
        return Err(format!(
            "`/usr/bin/install_name_tool -delete_rpath` failed on `{}` ({}): {}",
            path.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let codesign_bin = Path::new("/usr/bin/codesign");
    if codesign_bin.is_file() {
        let ident = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("slime-bin");
        let signed = Command::new(codesign_bin)
            .envs(sanitize_env_for_repro())
            .args(["--force", "--sign", "-", "--identifier", ident])
            .arg(path)
            .output()
            .map_err(|e| {
                format!(
                    "failed to invoke `/usr/bin/codesign` on `{}`: {e}",
                    path.display()
                )
            })?;
        if !signed.status.success() {
            return Err(format!(
                "`/usr/bin/codesign` failed on `{}` ({}): {}",
                path.display(),
                signed.status,
                String::from_utf8_lossy(&signed.stderr).trim()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_macho_rpaths_and_detects_at_rpath_deps() {
        let unused = "\
Load command 12
          cmd LC_LOAD_DYLIB
      cmdsize 56
         name /usr/lib/libSystem.B.dylib (offset 24)
Load command 13
          cmd LC_RPATH
      cmdsize 56
         path /opt/conda/my tools/env/bin/../lib (offset 12)
Load command 14
          cmd LC_RPATH
      cmdsize 56
         path /opt/conda/my tools/env/bin/../lib (offset 12)
";
        let (rpaths, has_dep) = parse_macho_rpaths_and_at_rpath_dep(unused);
        assert_eq!(rpaths, vec!["/opt/conda/my tools/env/bin/../lib"]);
        assert!(!has_dep);

        let used = "\
Load command 12
          cmd LC_LOAD_WEAK_DYLIB
      cmdsize 48
         name @rpath/libssl.3.dylib (offset 24)
Load command 13
          cmd LC_RPATH
      cmdsize 56
         path /opt/conda/env/lib (offset 12)
";
        let (rpaths2, has_dep2) = parse_macho_rpaths_and_at_rpath_dep(used);
        assert_eq!(rpaths2, vec!["/opt/conda/env/lib"]);
        assert!(has_dep2);
    }
}
