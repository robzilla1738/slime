//! Pure-Rust binary container inspectors (ELF64 dynamic libs/loader/debug/gaps,
//! Mach-O 64-bit load commands, HTML bundle payload partitioning, base64 decoder,
//! and source-to-symbol dependency graph resolution).

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::Path;

use slime_mir::no_alloc::callees_of;
use slime_pkg::{compile_package, CompilePkgOptions, TargetKind};

/// Dynamic loader and shared-library metadata extracted from a native binary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NativeLinkInfo {
    /// Dynamic loader path (`PT_INTERP` / `LC_LOAD_DYLINKER`), if dynamically linked.
    pub loader: Option<String>,
    /// Shared library dependencies (`DT_NEEDED` / `LC_LOAD_DYLIB`).
    pub dynamic_libs: Vec<String>,
    /// Embedded debug section/segment names discovered inside the primary binary.
    pub debug_sections: Vec<String>,
    /// Exact file bytes belonging to debug sections inside the primary binary.
    pub debug_section_bytes: u64,
    /// Exact file bytes occupied by ELF headers, program headers, section table, and alignment pads.
    pub uncovered_container_bytes: u64,
    /// Exact file-backed bytes per ELF section name (when ELF64 parsed cleanly).
    pub elf_section_file_bytes: BTreeMap<String, u64>,
}

/// Inspects an ELF binary for loader path, `DT_NEEDED` libraries, debug sections,
/// and exact uncovered container/padding bytes.
pub(crate) fn inspect_elf(bytes: &[u8]) -> Result<NativeLinkInfo, String> {
    if bytes.len() < 64 || &bytes[..4] != b"\x7fELF" {
        return Err("not an ELF binary".to_owned());
    }
    let class = bytes[4];
    let data = bytes[5];
    if class != 2 {
        return Ok(NativeLinkInfo::default());
    }
    let le = match data {
        1 => true,
        2 => false,
        _ => return Err(format!("invalid ELF endianness byte {data}")),
    };

    let read_u16 = |off: usize| -> Result<u16, String> {
        let s = bytes.get(off..off + 2).ok_or("ELF header truncated (u16)")?;
        Ok(if le {
            u16::from_le_bytes([s[0], s[1]])
        } else {
            u16::from_be_bytes([s[0], s[1]])
        })
    };
    let read_u32 = |off: usize| -> Result<u32, String> {
        let s = bytes.get(off..off + 4).ok_or("ELF header truncated (u32)")?;
        Ok(if le {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };
    let read_u64 = |off: usize| -> Result<u64, String> {
        let s = bytes.get(off..off + 8).ok_or("ELF header truncated (u64)")?;
        let arr: [u8; 8] = s.try_into().map_err(|_| "ELF u64 slice error")?;
        Ok(if le {
            u64::from_le_bytes(arr)
        } else {
            u64::from_be_bytes(arr)
        })
    };

    let e_phoff = read_u64(32)?;
    let e_shoff = read_u64(40)?;
    let e_phentsize = read_u16(54)? as usize;
    let e_phnum = read_u16(56)? as usize;
    let e_shentsize = read_u16(58)? as usize;
    let e_shnum = read_u16(60)? as usize;
    let e_shstrndx = read_u16(62)? as usize;

    let mut info = NativeLinkInfo::default();
    let file_len = bytes.len() as u64;

    if e_phoff > 0 && e_phentsize >= 56 {
        for i in 0..e_phnum {
            let off = (e_phoff as usize)
                .checked_add(i.checked_mul(e_phentsize).ok_or("ELF phdr overflow")?)
                .ok_or("ELF phdr offset overflow")?;
            if off + 56 > bytes.len() {
                break;
            }
            let p_type = read_u32(off)?;
            if p_type == 3 {
                // PT_INTERP
                let p_offset = read_u64(off + 8)?;
                let p_filesz = read_u64(off + 32)?;
                if let Some(interp) = slice_range(bytes, p_offset, p_filesz) {
                    info.loader = Some(cstr_lossy(interp));
                }
            }
        }
    }

    let mut ranges: Vec<(u64, u64)> = Vec::new();
    let mut dynamic_secs: Vec<(u64, u64, usize)> = Vec::new();
    let mut sh_headers: Vec<(u32, u32, u64, u64, u32)> = Vec::new();

    if e_shoff > 0 && e_shentsize >= 64 && e_shnum > 0 {
        for i in 0..e_shnum {
            let off = (e_shoff as usize)
                .checked_add(i.checked_mul(e_shentsize).ok_or("ELF shdr overflow")?)
                .ok_or("ELF shdr offset overflow")?;
            if off + 64 > bytes.len() {
                return Err("ELF section header table truncated".to_owned());
            }
            let sh_name = read_u32(off)?;
            let sh_type = read_u32(off + 4)?;
            let sh_offset = read_u64(off + 24)?;
            let sh_size = read_u64(off + 32)?;
            let sh_link = read_u32(off + 40)?;
            sh_headers.push((sh_name, sh_type, sh_offset, sh_size, sh_link));
            if sh_type == 6 {
                dynamic_secs.push((sh_offset, sh_size, sh_link as usize));
            }
        }
        let shstrtab = sh_headers
            .get(e_shstrndx)
            .and_then(|&(_, _, off, size, _)| slice_range(bytes, off, size));
        for &(sh_name, sh_type, sh_offset, sh_size, _) in &sh_headers {
            // SHT_NULL (0) and SHT_NOBITS (8) occupy zero file bytes.
            if sh_type == 0 || sh_type == 8 || sh_size == 0 {
                continue;
            }
            let end = sh_offset.saturating_add(sh_size).min(file_len);
            if sh_offset >= file_len || end <= sh_offset {
                continue;
            }
            let file_bytes = end - sh_offset;
            ranges.push((sh_offset, end));
            let name = shstrtab
                .and_then(|tab| read_cstr_at(tab, sh_name as usize))
                .unwrap_or_else(|| format!("section@{sh_offset}"));
            if is_elf_debug_section(&name) {
                info.debug_sections.push(name.clone());
                info.debug_section_bytes += file_bytes;
            }
            *info.elf_section_file_bytes.entry(name).or_default() += file_bytes;
        }
    }

    for (dyn_off, dyn_size, str_idx) in dynamic_secs {
        let Some(dyn_bytes) = slice_range(bytes, dyn_off, dyn_size) else {
            continue;
        };
        let Some(&(_, _, str_off, str_size, _)) = sh_headers.get(str_idx) else {
            continue;
        };
        let Some(dynstr) = slice_range(bytes, str_off, str_size) else {
            continue;
        };
        let mut cursor = 0usize;
        while cursor + 16 <= dyn_bytes.len() {
            let tag_bytes: [u8; 8] = dyn_bytes[cursor..cursor + 8]
                .try_into()
                .map_err(|_| "ELF dynamic tag slice error")?;
            let val_bytes: [u8; 8] = dyn_bytes[cursor + 8..cursor + 16]
                .try_into()
                .map_err(|_| "ELF dynamic val slice error")?;
            let tag = if le {
                i64::from_le_bytes(tag_bytes)
            } else {
                i64::from_be_bytes(tag_bytes)
            };
            let val = if le {
                u64::from_le_bytes(val_bytes)
            } else {
                u64::from_be_bytes(val_bytes)
            };
            if tag == 0 {
                break;
            }
            if tag == 1 {
                if let Some(lib) = read_cstr_at(dynstr, val as usize) {
                    if !info.dynamic_libs.contains(&lib) {
                        info.dynamic_libs.push(lib);
                    }
                }
            }
            cursor += 16;
        }
    }

    ranges.sort_unstable();
    let mut covered = 0u64;
    let mut cur_end = 0u64;
    for (start, end) in ranges {
        if start >= cur_end {
            covered += end - start;
            cur_end = end;
        } else if end > cur_end {
            covered += end - cur_end;
            cur_end = end;
        }
    }
    info.uncovered_container_bytes = file_len.saturating_sub(covered);
    info.debug_sections.sort();
    info.debug_sections.dedup();
    Ok(info)
}

/// Inspects a thin 64-bit little-endian Mach-O binary for dylinker, dylibs, and `__DWARF`.
pub(crate) fn inspect_macho64(bytes: &[u8]) -> Result<NativeLinkInfo, String> {
    if bytes.len() < 32 || bytes[..4] != 0xfeed_facfu32.to_le_bytes() {
        return Err("not a thin 64-bit little-endian Mach-O binary".to_owned());
    }
    let ncmds = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
    let sizeofcmds = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]) as usize;
    let cmd_end = 32usize
        .checked_add(sizeofcmds)
        .ok_or("Mach-O load command size overflow")?;
    if cmd_end > bytes.len() {
        return Err("Mach-O load commands extend past EOF".to_owned());
    }
    let mut info = NativeLinkInfo::default();
    let mut pos = 32usize;
    for _ in 0..ncmds {
        if pos + 8 > cmd_end {
            return Err("Mach-O load command table truncated".to_owned());
        }
        let cmd = u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        let cmdsize =
            u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]])
                as usize;
        if cmdsize < 8 || pos + cmdsize > cmd_end {
            return Err(format!("invalid Mach-O load command size {cmdsize} at {pos}"));
        }
        match cmd {
            0x0e if cmdsize >= 12 => {
                // LC_LOAD_DYLINKER
                let str_off = u32::from_le_bytes([
                    bytes[pos + 8],
                    bytes[pos + 9],
                    bytes[pos + 10],
                    bytes[pos + 11],
                ]) as usize;
                if str_off < cmdsize {
                    if let Some(loader) = read_cstr_at(&bytes[pos..pos + cmdsize], str_off) {
                        info.loader = Some(loader);
                    }
                }
            }
            0x0c | 0x8000_0018 | 0x8000_001f | 0x8000_0023 if cmdsize >= 24 => {
                // LC_LOAD_DYLIB / WEAK / REEXPORT / UPWARD
                let str_off = u32::from_le_bytes([
                    bytes[pos + 8],
                    bytes[pos + 9],
                    bytes[pos + 10],
                    bytes[pos + 11],
                ]) as usize;
                if str_off < cmdsize {
                    if let Some(lib) = read_cstr_at(&bytes[pos..pos + cmdsize], str_off) {
                        if !info.dynamic_libs.contains(&lib) {
                            info.dynamic_libs.push(lib);
                        }
                    }
                }
            }
            0x19 if cmdsize >= 72 => {
                // LC_SEGMENT_64
                let segname = cstr_lossy(&bytes[pos + 8..pos + 24]);
                let filesize = u64::from_le_bytes(
                    bytes[pos + 48..pos + 56]
                        .try_into()
                        .map_err(|_| "Mach-O filesize slice error")?,
                );
                if segname == "__DWARF" && filesize > 0 {
                    info.debug_sections.push(segname);
                    info.debug_section_bytes += filesize;
                }
            }
            _ => {}
        }
        pos += cmdsize;
    }
    Ok(info)
}

/// Extracted payload sizes from a self-contained HTML web bundle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HtmlBundleParts {
    /// Decoded embedded WebAssembly module/component bytes (if present).
    pub wasm_bytes: Option<Vec<u8>>,
    /// Raw bytes in the HTML devoted to base64-encoded Wasm text (minus decoded bytes = base64 overhead).
    pub wasm_encoded_bytes: u64,
    /// Bytes devoted to embedded shader text (`SLIME_WGSL` / `SLIME_MSL` / `SLIME_GLSL`).
    pub shader_bytes: u64,
    /// Bytes devoted to embedded font data URIs (`data:font/...` or `url(...woff2|woff|ttf|otf...)`).
    pub font_bytes: u64,
    /// Bytes devoted to embedded JSON manifests/descriptors (`SLIME_MANIFEST`, `SLIME_DESCRIPTOR`).
    pub asset_bytes: u64,
    /// Remaining HTML/CSS/JS loader shell bytes (always reconciles to exact file length).
    pub host_glue_bytes: u64,
}

/// Partitions a self-contained HTML bundle into exact non-overlapping byte counts.
pub(crate) fn inspect_html_bundle(html: &[u8]) -> HtmlBundleParts {
    let text = String::from_utf8_lossy(html);
    let mut parts = HtmlBundleParts::default();

    for line in text.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("const SLIME_WGSL = ") {
            let trimmed = rest.trim_end_matches(['\r', '\n', ';']);
            parts.shader_bytes += trimmed.len() as u64;
            parts.host_glue_bytes += (line.len() - trimmed.len()) as u64;
            continue;
        }
        if line.starts_with("const SLIME_MANIFEST = ")
            || line.starts_with("const SLIME_DESCRIPTOR = ")
        {
            if let Some(eq) = line.find("= ") {
                let val = line[eq + 2..].trim_end_matches(['\r', '\n', ';']);
                parts.asset_bytes += val.len() as u64;
                parts.host_glue_bytes += (line.len() - val.len()) as u64;
                continue;
            }
        }
        if parts.wasm_bytes.is_none() {
            if let Some((b64, decoded)) = extract_embedded_wasm_base64(line) {
                parts.wasm_encoded_bytes += b64.len() as u64;
                parts.wasm_bytes = Some(decoded);
                parts.host_glue_bytes += (line.len() - b64.len()) as u64;
                continue;
            }
        }
        let font_len = embedded_font_data_len(line);
        if font_len > 0 {
            parts.font_bytes += font_len;
            parts.host_glue_bytes += (line.len() as u64).saturating_sub(font_len);
            continue;
        }
        parts.host_glue_bytes += line.len() as u64;
    }

    // Double-check exact reconciliation against `html.len()`.
    let total = parts.wasm_encoded_bytes
        + parts.shader_bytes
        + parts.font_bytes
        + parts.asset_bytes
        + parts.host_glue_bytes;
    if total != html.len() as u64 {
        let diff = (html.len() as i64) - (total as i64);
        if diff > 0 {
            parts.host_glue_bytes += diff as u64;
        } else {
            parts.host_glue_bytes = parts.host_glue_bytes.saturating_sub((-diff) as u64);
        }
    }
    parts
}

fn extract_embedded_wasm_base64(line: &str) -> Option<(&str, Vec<u8>)> {
    // Handles both `data:application/wasm;base64,...` and `AGFzbQE` / `AGFzbQ0` base64 literals.
    for prefix in ["AGFzbQ", "data:application/wasm;base64,"] {
        let Some(start_raw) = line.find(prefix) else {
            continue;
        };
        let start = if prefix.starts_with("data:") {
            start_raw + prefix.len()
        } else {
            start_raw
        };
        let bytes = &line.as_bytes()[start..];
        let len = bytes
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(**b, b'+' | b'/' | b'='))
            .count();
        if len >= 12 {
            let b64 = &line[start..start + len];
            if let Ok(decoded) = decode_base64(b64) {
                if decoded.len() >= 8 && &decoded[..4] == b"\0asm" {
                    return Some((b64, decoded));
                }
            }
        }
    }
    None
}

fn embedded_font_data_len(line: &str) -> u64 {
    let mut total = 0u64;
    for marker in [
        "data:font/",
        "data:application/font-woff",
        "data:application/x-font-ttf",
    ] {
        let mut rest = line;
        while let Some(pos) = rest.find(marker) {
            let after = &rest[pos..];
            let end = after
                .find([')', '"', '\''])
                .unwrap_or(after.len());
            total += end as u64;
            rest = &after[end..];
        }
    }
    total
}

/// Decodes standard padded/unpadded RFC 4648 base64 into bytes.
pub(crate) fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.len() % 4 == 1 {
        return Err("invalid base64 length".to_owned());
    }
    let val = |b: u8| -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("invalid base64 byte 0x{b:02x}")),
        }
    };
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    let mut i = 0usize;
    while i < clean.len() {
        let rem = clean.len() - i;
        let a = val(clean[i])?;
        let b = val(clean[i + 1])?;
        out.push((a << 2) | (b >> 4));
        if rem >= 3 && clean[i + 2] != b'=' {
            let c = val(clean[i + 2])?;
            out.push((b << 4) | (c >> 2));
            if rem >= 4 && clean[i + 3] != b'=' {
                let d = val(clean[i + 3])?;
                out.push((c << 6) | d);
            }
        }
        i += 4;
    }
    Ok(out)
}

/// Source-level dependency metadata used to attach real call chains and generic origins.
#[derive(Debug, Clone, Default)]
pub(crate) struct SourceGraph {
    /// Shortest BFS call path from an export/entry root to each reachable MIR symbol.
    pub symbol_paths: BTreeMap<String, Vec<String>>,
    /// Generic specialization template and type arguments keyed by emitted symbol name.
    pub specializations: BTreeMap<String, (String, Vec<String>)>,
    /// Embedded asset paths declared in source (`mir.embedded_assets`).
    pub embedded_assets: Vec<String>,
}

/// Loads source or package graph for `target` (`native` or `web`) and computes BFS paths.
pub(crate) fn load_source_graph(source_path: &str, is_web: bool) -> Result<SourceGraph, String> {
    let p = Path::new(source_path);
    let target_kind = if is_web {
        TargetKind::Web
    } else {
        TargetKind::Native
    };
    let pkg_dir = crate::commands::resolve_package_dir(source_path).or_else(|| {
        if p.is_dir() {
            Some(p.to_path_buf())
        } else if p.ends_with("slime.toml") {
            p.parent().map(Path::to_path_buf)
        } else {
            None
        }
    });
    let (package, hir, check) = if let Some(dir) = pkg_dir {
        let pkg = compile_package(
            &dir,
            &CompilePkgOptions {
                target: target_kind,
                offline: true,
                ..Default::default()
            },
        )
        .map_err(|ds| {
            ds.into_iter()
                .map(|d| d.message)
                .collect::<Vec<_>>()
                .join("\n")
        })?;
        (pkg.graph.root_name, pkg.hir, pkg.check)
    } else {
        let text = fs::read_to_string(source_path)
            .map_err(|e| format!("failed to read source `{source_path}`: {e}"))?;
        let edition = slime_pkg::Manifest::source_edition(p)?;
        let (hir, check) = slime_lower::compile_source_for_target_with_edition(
            &text,
            target_kind.pointer_width(),
            edition,
        )
            .map_err(|ds| {
                ds.into_iter()
                    .map(|d| d.message)
                    .collect::<Vec<_>>()
                    .join("\n")
            })?;
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("main")
            .replace('-', "_");
        (stem, hir, check)
    };

    let mir = slime_lower::lower_to_mir(&package, &hir, &check).map_err(|ds| {
        ds.into_iter()
            .map(|d| d.message)
            .collect::<Vec<_>>()
            .join("\n")
    })?;

    let explicit = hir.fns.values().any(|f| f.attrs.export.is_some());
    let mut queue = VecDeque::new();
    let mut paths: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for f in &mir.functions {
        let export = hir
            .fns
            .values()
            .find(|h| h.owner.is_none() && h.trait_id.is_none() && h.name == f.name)
            .and_then(|h| h.attrs.export.as_ref());
        if f.name == "main" || export.is_some() || (!explicit && f.is_pub) {
            let alias = export.and_then(|a| a.as_ref()).unwrap_or(&f.name);
            let mut chain = vec![alias.clone()];
            if alias != &f.name {
                paths.entry(alias.clone()).or_insert_with(|| chain.clone());
                chain.push(f.name.clone());
            }
            paths.entry(f.name.clone()).or_insert(chain);
            queue.push_back(f.id);
        }
    }

    while let Some(id) = queue.pop_front() {
        let f = &mir.functions[id.index()];
        let Some(base_chain) = paths.get(&f.name).cloned() else {
            continue;
        };
        for (to, _) in callees_of(f).0 {
            let next = &mir.functions[to.index()].name;
            if !paths.contains_key(next) {
                let mut chain = base_chain.clone();
                chain.push(next.clone());
                paths.insert(next.clone(), chain);
                queue.push_back(to);
            }
        }
    }

    let specializations = mir
        .specializations
        .iter()
        .map(|(sym, cost)| (sym.clone(), (cost.template.clone(), cost.arguments.clone())))
        .collect();
    let mut embedded_assets: Vec<String> = mir
        .embedded_assets
        .values()
        .map(|p| p.display().to_string())
        .collect();
    embedded_assets.sort();
    embedded_assets.dedup();

    Ok(SourceGraph {
        symbol_paths: paths,
        specializations,
        embedded_assets,
    })
}

/// Returns `true` when an ELF section name carries debug or non-runtime symbol info.
pub(crate) fn is_elf_debug_section(name: &str) -> bool {
    name.starts_with(".debug")
        || name.starts_with(".zdebug")
        || matches!(name, ".gdb_index" | ".symtab" | ".strtab")
}

/// Returns `true` when a section name is a structural container/linker metadata section.
pub(crate) fn is_container_section_name(name: &str) -> bool {
    matches!(
        name,
        "type"
            | "import"
            | "function"
            | "table"
            | "memory"
            | "global"
            | "export"
            | "start"
            | "element"
            | "datacount"
            | "tag"
            | ".shstrtab"
            | ".dynsym"
            | ".dynstr"
            | ".hash"
            | ".gnu.hash"
            | ".gnu.version"
            | ".gnu.version_r"
            | ".gnu.version_d"
            | ".rela.dyn"
            | ".rela.plt"
            | ".rel.dyn"
            | ".rel.plt"
            | ".dynamic"
            | ".got"
            | ".got.plt"
            | ".plt"
            | ".plt.got"
            | ".plt.sec"
            | ".init"
            | ".fini"
            | ".init_array"
            | ".fini_array"
            | ".eh_frame"
            | ".eh_frame_hdr"
            | ".note.ABI-tag"
            | ".note.gnu.build-id"
            | ".note.gnu.property"
            | ".comment"
            | ".relro_padding"
            | "__unwind_info"
            | "__eh_frame"
            | "__got"
            | "__la_symbol_ptr"
            | "__LINKEDIT"
            | "__HEADER"
            | "header"
            | "padding"
    )
}

fn slice_range(bytes: &[u8], off: u64, len: u64) -> Option<&[u8]> {
    let start = usize::try_from(off).ok()?;
    let size = usize::try_from(len).ok()?;
    let end = start.checked_add(size)?;
    bytes.get(start..end)
}

fn read_cstr_at(table: &[u8], offset: usize) -> Option<String> {
    let tail = table.get(offset..)?;
    Some(cstr_lossy(tail))
}

fn cstr_lossy(bytes: &[u8]) -> String {
    let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..len]).into_owned()
}
