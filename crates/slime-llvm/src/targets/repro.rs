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
