//! Split debug symbols into companion artifacts and separate byte reporting so shipping
//! desktop installers stay free of DWARF/PDB payloads and build-machine paths.

use flate2::write::GzEncoder;
use flate2::Compression;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{dir_or_file_size, find_on_path, json_escape, TarBuilder};

/// Separated byte accounting required by X03 across installed, compressed, library, and debug payloads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub(super) struct ByteBreakdown {
    pub installed_bytes: u64,
    pub compressed_bytes: u64,
    pub app_binary_bytes: u64,
    pub library_bytes: u64,
    pub resource_bytes: u64,
    pub metadata_bytes: u64,
    pub debug_bytes: u64,
}

#[allow(dead_code)]
impl ByteBreakdown {
    pub fn under_5mb_installed(&self) -> bool {
        self.installed_bytes < 5_000_000
    }

    pub fn to_json(&self) -> String {
        format!(
            r#"{{"installed_bytes":{},"compressed_bytes":{},"app_binary_bytes":{},"library_bytes":{},"resource_bytes":{},"metadata_bytes":{},"debug_bytes":{},"under_5mb_installed":{}}}"#,
            self.installed_bytes,
            self.compressed_bytes,
            self.app_binary_bytes,
            self.library_bytes,
            self.resource_bytes,
            self.metadata_bytes,
            self.debug_bytes,
            self.under_5mb_installed()
        )
    }
}

/// Result of splitting or harvesting companion debug symbols for a packaged executable.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(super) struct SplitSymbolsReport {
    pub sidecar_path: Option<PathBuf>,
    pub archive_path: Option<PathBuf>,
    pub sha256_path: Option<PathBuf>,
    pub debug_bytes: u64,
    pub uuid_match: Option<bool>,
    pub tool: String,
}

#[allow(dead_code)]
impl SplitSymbolsReport {
    pub fn empty(reason: &str) -> Self {
        Self {
            sidecar_path: None,
            archive_path: None,
            sha256_path: None,
            debug_bytes: 0,
            uuid_match: None,
            tool: reason.to_owned(),
        }
    }

    pub fn to_json(&self) -> String {
        let sidecar = self
            .sidecar_path
            .as_ref()
            .map(|p| format!("\"{}\"", json_escape(&p.display().to_string())))
            .unwrap_or_else(|| "null".to_owned());
        let archive = self
            .archive_path
            .as_ref()
            .map(|p| format!("\"{}\"", json_escape(&p.display().to_string())))
            .unwrap_or_else(|| "null".to_owned());
        let sha = self
            .sha256_path
            .as_ref()
            .map(|p| format!("\"{}\"", json_escape(&p.display().to_string())))
            .unwrap_or_else(|| "null".to_owned());
        let uuid = match self.uuid_match {
            Some(true) => "true",
            Some(false) => "false",
            None => "null",
        };
        format!(
            r#"{{"sidecar_path":{sidecar},"archive_path":{archive},"sha256_path":{sha},"debug_bytes":{},"uuid_match":{uuid},"tool":"{}"}}"#,
            self.debug_bytes,
            json_escape(&self.tool)
        )
    }
}

/// Deterministic RFC 1952 gzip compression using the existing `flate2` dependency (mtime=0).
#[allow(dead_code)]
pub(super) fn gzip_compress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data)
        .map_err(|e| format!("gzip compression failed: {e}"))?;
    enc.finish()
        .map_err(|e| format!("gzip finish failed: {e}"))
}

fn add_path_recursive(tar: &mut TarBuilder, base: &Path, path: &Path, prefix: &str) -> Result<(), String> {
    let rel = path
        .strip_prefix(base)
        .map_err(|e| format!("invalid archive prefix for {}: {e}", path.display()))?;
    let rel_posix = rel.to_string_lossy().replace('\\', "/");
    let entry_name = if rel_posix.is_empty() {
        prefix.to_owned()
    } else {
        format!("{prefix}/{rel_posix}")
    };
    if path.is_dir() {
        tar.add_dir(&format!("./{entry_name}/"))?;
        let mut children: Vec<PathBuf> = fs::read_dir(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?
            .flatten()
            .map(|e| e.path())
            .collect();
        children.sort();
        for child in children {
            add_path_recursive(tar, base, &child, prefix)?;
        }
    } else if path.is_file() {
        let data = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        tar.add_file(&format!("./{entry_name}"), &data, 0o644)?;
    }
    Ok(())
}

/// Writes a deterministic `<out_tar_gz>` + `<out_tar_gz>.sha256` companion archive for a symbol
/// file or `.dSYM` directory.
#[allow(dead_code)]
pub(super) fn write_symbols_archive(src: &Path, out_tar_gz: &Path) -> Result<(u64, PathBuf), String> {
    if let Some(parent) = out_tar_gz.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let name = src
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("invalid symbol filename")?;
    let mut tar = TarBuilder::new();
    add_path_recursive(&mut tar, src, src, name)?;
    let gz = gzip_compress(&tar.finish())?;
    fs::write(out_tar_gz, &gz)
        .map_err(|e| format!("failed to write {}: {e}", out_tar_gz.display()))?;
    let digest = slime_pkg::sha256_hex(&gz);
    let archive_file = out_tar_gz
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("invalid symbol archive filename")?;
    let sha_path = PathBuf::from(format!("{}.sha256", out_tar_gz.display()));
    fs::write(&sha_path, format!("{digest}  {archive_file}\n"))
        .map_err(|e| format!("failed to write {}: {e}", sha_path.display()))?;
    Ok((gz.len() as u64, sha_path))
}

/// Returns `true` when an ELF64 little-endian binary contains any `.debug_*` section.
#[allow(dead_code)]
pub(super) fn elf_has_debug_sections(bytes: &[u8]) -> bool {
    if bytes.len() < 64 || &bytes[..4] != b"\x7fELF" || bytes[4] != 2 || bytes[5] != 1 {
        return false;
    }
    let e_shoff = u64::from_le_bytes(bytes[40..48].try_into().unwrap_or([0; 8])) as usize;
    let e_shentsize = u16::from_le_bytes(bytes[58..60].try_into().unwrap_or([0; 2])) as usize;
    let e_shnum = u16::from_le_bytes(bytes[60..62].try_into().unwrap_or([0; 2])) as usize;
    let e_shstrndx = u16::from_le_bytes(bytes[62..64].try_into().unwrap_or([0; 2])) as usize;
    if e_shentsize < 64 || e_shstrndx >= e_shnum {
        return false;
    }
    let Some(shstr_hdr) = e_shoff.checked_add(e_shstrndx.saturating_mul(e_shentsize)) else {
        return false;
    };
    if shstr_hdr + 40 > bytes.len() {
        return false;
    }
    let shstr_off = u64::from_le_bytes(bytes[shstr_hdr + 24..shstr_hdr + 32].try_into().unwrap_or([0; 8])) as usize;
    let shstr_sz = u64::from_le_bytes(bytes[shstr_hdr + 32..shstr_hdr + 40].try_into().unwrap_or([0; 8])) as usize;
    let Some(shstr) = bytes.get(shstr_off..shstr_off.saturating_add(shstr_sz)) else {
        return false;
    };
    for i in 0..e_shnum {
        let Some(hdr) = e_shoff.checked_add(i.saturating_mul(e_shentsize)) else {
            return false;
        };
        if hdr + 4 > bytes.len() {
            return false;
        }
        let sh_name = u32::from_le_bytes(bytes[hdr..hdr + 4].try_into().unwrap_or([0; 4])) as usize;
        if let Some(tail) = shstr.get(sh_name..) {
            let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
            if tail[..end].starts_with(b".debug_") {
                return true;
            }
        }
    }
    false
}

/// If `bytes` is an ELF binary with `.debug_*` sections and `objcopy` is installed, splits
/// debug info into `out_dir/symbols/<slug>-<version>-<arch>.debug` (+ deterministic `.tar.gz`
/// and `.sha256`) and returns the stripped binary bytes without mutating the caller's input.
#[allow(dead_code)]
pub(super) fn maybe_split_elf_bytes(
    out_dir: &Path,
    slug: &str,
    version: &str,
    arch: &str,
    bytes: &[u8],
) -> Result<Vec<u8>, String> {
    if !elf_has_debug_sections(bytes) {
        return Ok(bytes.to_vec());
    }
    let stage = out_dir.join(format!(".symbols-stage-{slug}"));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage)
        .map_err(|e| format!("failed to create {}: {e}", stage.display()))?;
    let staged_bin = stage.join(slug);
    let write_res = super::write_file_mode(&staged_bin, bytes, 0o755);
    if let Err(e) = write_res {
        let _ = fs::remove_dir_all(&stage);
        return Err(e);
    }
    let sym_dir = out_dir.join("symbols");
    let out_debug = sym_dir.join(format!("{slug}-{version}-{arch}.debug"));
    let report = split_elf_symbols(&staged_bin, &out_debug)?;
    let stripped = fs::read(&staged_bin)
        .map_err(|e| format!("failed to read stripped {}: {e}", staged_bin.display()));
    let _ = fs::remove_dir_all(&stage);
    if let Some(sidecar) = &report.sidecar_path {
        let archive = sym_dir.join(format!("{slug}-{version}-{arch}-symbols.tar.gz"));
        let _ = write_symbols_archive(sidecar, &archive)?;
    }
    stripped
}

/// Builds the `--add-gnu-debuglink` argument using the basename only so zero host build paths
/// leak into the shipped binary.
#[allow(dead_code)]
fn gnu_debuglink_arg(debug_file: &Path) -> Result<String, String> {
    let base = debug_file
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && !n.contains('/') && !n.contains('\\'))
        .ok_or("invalid debug symbol filename")?;
    Ok(format!("--add-gnu-debuglink={base}"))
}

/// Splits debug symbols out of an ELF executable into `out_debug`, strips debug sections from
/// `binary`, and links it via basename-only `.gnu_debuglink`.
#[allow(dead_code)]
pub(super) fn split_elf_symbols(binary: &Path, out_debug: &Path) -> Result<SplitSymbolsReport, String> {
    let tool = find_on_path("llvm-objcopy")
        .or_else(|| find_on_path("objcopy"))
        .ok_or_else(|| {
            format!(
                "splitting ELF debug symbols from {} requires `llvm-objcopy` or `objcopy`",
                binary.display()
            )
        })?;
    if let Some(parent) = out_debug.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let only = Command::new(&tool)
        .args(["--only-keep-debug"])
        .arg(binary)
        .arg(out_debug)
        .output()
        .map_err(|e| format!("failed to run {}: {e}", tool.display()))?;
    if !only.status.success() {
        return Err(format!(
            "split debug failed for {}: {}",
            binary.display(),
            String::from_utf8_lossy(&only.stderr)
        ));
    }
    let debuglink = gnu_debuglink_arg(out_debug)?;
    // Run in the debug directory with an absolute binary path so GNU debuglink stores basename only.
    let abs_bin = std::path::absolute(binary).map_err(|e| e.to_string())?;
    let debug_dir = out_debug.parent().unwrap_or(Path::new("."));
    let strip = Command::new(&tool)
        .current_dir(debug_dir)
        .args(["--strip-debug", &debuglink])
        .arg(&abs_bin)
        .output()
        .map_err(|e| format!("failed to strip {}: {e}", binary.display()))?;
    if !strip.status.success() {
        return Err(format!(
            "strip + gnu-debuglink failed for {}: {}",
            binary.display(),
            String::from_utf8_lossy(&strip.stderr)
        ));
    }
    let debug_bytes = dir_or_file_size(out_debug);
    Ok(SplitSymbolsReport {
        sidecar_path: Some(out_debug.to_owned()),
        archive_path: None,
        sha256_path: None,
        debug_bytes,
        uuid_match: None,
        tool: tool
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("objcopy")
            .to_owned(),
    })
}

/// Copies an existing `.dSYM` or generates one via `dsymutil`, strips debug symbols from the
/// bundled Mach-O binary, and verifies `LC_UUID` parity between binary and `.dSYM`.
#[allow(dead_code)]
pub(super) fn split_macho_symbols(
    binary: &Path,
    dsym_source: Option<&Path>,
    out_dsym: &Path,
) -> Result<SplitSymbolsReport, String> {
    if !cfg!(target_os = "macos") {
        return Ok(SplitSymbolsReport::empty("non-macos"));
    }
    if let Some(parent) = out_dsym.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let _ = fs::remove_dir_all(out_dsym);
    let tool = if let Some(src) = dsym_source.filter(|p| p.is_dir()) {
        let status = Command::new("cp")
            .args(["-R"])
            .arg(src)
            .arg(out_dsym)
            .status()
            .map_err(|e| format!("failed to copy {}: {e}", src.display()))?;
        if !status.success() {
            return Err(format!("failed to copy dSYM from {}", src.display()));
        }
        "existing-dsym"
    } else {
        let out = Command::new("dsymutil")
            .arg(binary)
            .args(["-o"])
            .arg(out_dsym)
            .output()
            .map_err(|e| format!("failed to run dsymutil: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "dsymutil failed for {}: {}",
                binary.display(),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        "dsymutil"
    };
    let strip = Command::new("/usr/bin/strip")
        .args(["-S"])
        .arg(binary)
        .output()
        .map_err(|e| format!("failed to run /usr/bin/strip: {e}"))?;
    if !strip.status.success() {
        return Err(format!(
            "strip -S failed for {}: {}",
            binary.display(),
            String::from_utf8_lossy(&strip.stderr)
        ));
    }
    let dwarf_dir = out_dsym.join("Contents/Resources/DWARF");
    let dwarf_file = fs::read_dir(&dwarf_dir)
        .map_err(|e| format!("dSYM bundle {} missing Contents/Resources/DWARF: {e}", out_dsym.display()))?
        .find_map(|e| e.ok().map(|x| x.path()))
        .ok_or_else(|| format!("dSYM bundle {} contains no DWARF binary", out_dsym.display()))?;
    let bin_uuid = super::macos::binary_uuid(binary)?
        .ok_or_else(|| format!("missing LC_UUID in Mach-O binary {}", binary.display()))?;
    let dsym_uuid = super::macos::binary_uuid(&dwarf_file)?
        .ok_or_else(|| format!("missing LC_UUID in dSYM binary {}", dwarf_file.display()))?;
    let uuid_match = Some(bin_uuid == dsym_uuid);
    if bin_uuid != dsym_uuid {
        return Err(format!(
            "dSYM UUID mismatch for {} ({bin_uuid}) vs {} ({dsym_uuid})",
            binary.display(),
            out_dsym.display()
        ));
    }
    Ok(SplitSymbolsReport {
        sidecar_path: Some(out_dsym.to_owned()),
        archive_path: None,
        sha256_path: None,
        debug_bytes: dir_or_file_size(out_dsym),
        uuid_match,
        tool: tool.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gzip_compresses_and_debuglink_omits_host_paths() -> Result<(), Box<dyn std::error::Error>> {
        let data = b"SLIME_DESKTOP_REPEATED_DATA_".repeat(500);
        let gz = gzip_compress(&data)?;
        assert_eq!(&gz[..2], &[0x1f, 0x8b]);
        assert!(gz.len() < data.len() / 5, "expected real compression, got {} vs {}", gz.len(), data.len());
        let arg = gnu_debuglink_arg(Path::new("/tmp/private-build/notes.debug"))?;
        assert_eq!(arg, "--add-gnu-debuglink=notes.debug");
        Ok(())
    }

    #[test]
    fn byte_breakdown_and_symbol_archive_are_deterministic() -> Result<(), Box<dyn std::error::Error>> {
        let b = ByteBreakdown {
            installed_bytes: 4_500_000,
            compressed_bytes: 1_800_000,
            app_binary_bytes: 670_000,
            library_bytes: 3_500_000,
            resource_bytes: 300_000,
            metadata_bytes: 30_000,
            debug_bytes: 1_200_000,
        };
        assert!(b.under_5mb_installed());
        let json = b.to_json();
        assert!(json.contains(r#""under_5mb_installed":true"#));
        assert!(json.contains(r#""debug_bytes":1200000"#));

        let tmp = std::env::temp_dir().join(format!("slime_sym_arch_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp)?;
        let sym = tmp.join("notes.debug");
        fs::write(&sym, b"DWARF_LINE_TABLE".repeat(64))?;
        let a1 = tmp.join("a1.tar.gz");
        let a2 = tmp.join("a2.tar.gz");
        let (sz1, sha1) = write_symbols_archive(&sym, &a1)?;
        let (sz2, _sha2) = write_symbols_archive(&sym, &a2)?;
        assert_eq!(sz1, sz2);
        assert_eq!(fs::read(&a1)?, fs::read(&a2)?);
        let sha_txt = fs::read_to_string(&sha1)?;
        assert!(sha_txt.ends_with("  a1.tar.gz\n"));
        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }
}
