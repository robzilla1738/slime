//! Pure-Rust WebAssembly Component Model (`\0asm\x0d\x00\x01\x00`) parser and
//! byte-level reconciliation into shipping byte classes.

use std::collections::BTreeMap;

use slime_interop::{gzip_len, parse_wasm_size, WasmSizeError, WasmSizeReport};

/// Magic + version header for core WebAssembly modules (version 1, layer 0).
pub(crate) const CORE_WASM_HEADER: [u8; 8] = [0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00];

/// Magic + version header for WebAssembly Component Model binaries (version 13, layer 1).
pub(crate) const COMPONENT_WASM_HEADER: [u8; 8] = [0x00, b'a', b's', b'm', 0x0d, 0x00, 0x01, 0x00];

/// Hard limit on nested component depth to reject crafted recursion bombs.
pub(crate) const MAX_COMPONENT_DEPTH: usize = 16;

/// One parsed core module embedded inside a component (or standalone core module).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EmbeddedCoreModule {
    /// Logical path inside the component tree (e.g. `"core[0]"` or `"comp[0]/core[1]"`).
    pub path: String,
    /// Raw byte length of the embedded core module.
    pub raw_bytes: u64,
    /// Parsed core Wasm section/function summary.
    pub report: WasmSizeReport,
}

/// Complete section-level accounting for a WebAssembly Component binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ComponentReport {
    /// Exact raw component file length in bytes.
    pub raw_bytes: u64,
    /// Portable level-9 gzip byte length (miniz_oxide).
    pub gzip_bytes: u64,
    /// Container headers and section framing bytes (header + section ID + LEB128 lengths).
    pub container_bytes: u64,
    /// Component ABI/interface glue bytes (core-instance, core-type, instance, alias, type, canon, start, import, export, value).
    pub glue_bytes: u64,
    /// Custom debug/name/sourceMappingURL payload bytes across component and embedded core modules.
    pub debug_bytes: u64,
    /// Embedded asset/data bytes (non-debug custom sections and core Wasm data payloads).
    pub asset_bytes: u64,
    /// Core Wasm code bytes across all embedded core modules.
    pub code_bytes: u64,
    /// Number of nested components encountered.
    pub nested_components: u32,
    /// Flattened list of embedded core modules in traversal order.
    pub core_modules: Vec<EmbeddedCoreModule>,
    /// Named custom section byte totals (e.g. `"component:producers"` -> bytes).
    pub custom_sections: BTreeMap<String, u64>,
    /// Named section totals across the top-level component (e.g. `"canon"` -> bytes).
    pub section_totals: BTreeMap<String, u64>,
}

/// Returns `true` when `bytes` begins with the WebAssembly Component Model header.
pub(crate) fn is_wasm_component(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && bytes[..8] == COMPONENT_WASM_HEADER
}

/// Returns `true` when `bytes` begins with the core WebAssembly module header.
pub(crate) fn is_core_wasm(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && bytes[..8] == CORE_WASM_HEADER
}

/// Parses and strictly validates a WebAssembly Component binary, reconciling every byte.
pub(crate) fn parse_component_size(bytes: &[u8]) -> Result<ComponentReport, String> {
    if !is_wasm_component(bytes) {
        return Err("invalid WebAssembly Component header (expected \\0asm v13 layer 1)".to_owned());
    }
    let gzip = gzip_len(bytes).map_err(|e| format!("component gzip measurement failed: {e}"))? as u64;
    let mut out = ComponentReport {
        raw_bytes: bytes.len() as u64,
        gzip_bytes: gzip,
        container_bytes: 0,
        glue_bytes: 0,
        debug_bytes: 0,
        asset_bytes: 0,
        code_bytes: 0,
        nested_components: 0,
        core_modules: Vec::new(),
        custom_sections: BTreeMap::new(),
        section_totals: BTreeMap::new(),
    };
    parse_component_inner(bytes, "", 0, &mut out)?;
    let accounted = out.container_bytes
        + out.glue_bytes
        + out.debug_bytes
        + out.asset_bytes
        + out.code_bytes;
    if accounted != out.raw_bytes {
        return Err(format!(
            "component byte reconciliation failed: accounted={accounted} != raw={}",
            out.raw_bytes
        ));
    }
    Ok(out)
}

fn parse_component_inner(
    bytes: &[u8],
    prefix: &str,
    depth: usize,
    out: &mut ComponentReport,
) -> Result<(), String> {
    if depth > MAX_COMPONENT_DEPTH {
        return Err(format!(
            "WebAssembly component nesting exceeds max depth {MAX_COMPONENT_DEPTH}"
        ));
    }
    if bytes.len() < 8 || bytes[..8] != COMPONENT_WASM_HEADER {
        return Err(format!(
            "invalid nested WebAssembly component header at `{prefix}`"
        ));
    }
    out.container_bytes += 8;
    let mut pos = 8usize;
    let mut core_idx = 0usize;
    let mut comp_idx = 0usize;

    while pos < bytes.len() {
        let sec_start = pos;
        let id = bytes[pos];
        pos += 1;
        let (sec_len_u32, next) = read_leb_u32(bytes, pos)?;
        pos = next;
        let sec_len = sec_len_u32 as usize;
        let remaining = bytes.len().saturating_sub(pos);
        if sec_len > remaining {
            return Err(format!(
                "component section {id} declares {sec_len} bytes at offset {sec_start} but only {remaining} remain"
            ));
        }
        let header_bytes = (pos - sec_start) as u64;
        let payload = &bytes[pos..pos + sec_len];
        pos += sec_len;

        let sec_name = match id {
            0 => "custom",
            1 => "core_module",
            2 => "core_instance",
            3 => "core_type",
            4 => "component",
            5 => "instance",
            6 => "alias",
            7 => "type",
            8 => "canon",
            9 => "start",
            10 => "import",
            11 => "export",
            12 => "value",
            other => {
                return Err(format!(
                    "unknown WebAssembly component section id {other} at offset {sec_start}"
                ));
            }
        };
        if depth == 0 {
            *out.section_totals.entry(sec_name.to_owned()).or_default() +=
                header_bytes + sec_len as u64;
        }
        out.container_bytes += header_bytes;

        match id {
            0 => {
                let (name, name_end) = read_utf8_name(payload, 0)?;
                let body_len = sec_len as u64;
                let key = format!("component:{name}");
                *out.custom_sections.entry(key).or_default() += body_len;
                let _ = name_end;
                if is_debug_custom_section(&name) {
                    out.debug_bytes += body_len;
                } else if is_metadata_custom_section(&name) {
                    out.container_bytes += body_len;
                } else {
                    out.asset_bytes += body_len;
                }
            }
            1 => {
                let mod_path = if prefix.is_empty() {
                    format!("core[{core_idx}]")
                } else {
                    format!("{prefix}/core[{core_idx}]")
                };
                core_idx += 1;
                let core = parse_wasm_size(payload)
                    .map_err(|e: WasmSizeError| format!("embedded `{mod_path}` invalid: {e}"))?;
                fold_core_module_bytes(&core, out)?;
                out.core_modules.push(EmbeddedCoreModule {
                    path: mod_path,
                    raw_bytes: payload.len() as u64,
                    report: core,
                });
            }
            4 => {
                let child_prefix = if prefix.is_empty() {
                    format!("comp[{comp_idx}]")
                } else {
                    format!("{prefix}/comp[{comp_idx}]")
                };
                comp_idx += 1;
                out.nested_components += 1;
                parse_component_inner(payload, &child_prefix, depth + 1, out)?;
            }
            _ => {
                out.glue_bytes += sec_len as u64;
            }
        }
    }
    Ok(())
}

fn fold_core_module_bytes(core: &WasmSizeReport, out: &mut ComponentReport) -> Result<(), String> {
    let mut folded = 8u64;
    out.container_bytes += 8;
    for sec in &core.sections {
        let total = sec.total_bytes as u64;
        let payload = sec.payload_bytes as u64;
        let framing = total
            .checked_sub(payload)
            .ok_or_else(|| format!("core section `{}` framing underflow", sec.name))?;
        out.container_bytes += framing;
        folded += framing;
        if sec.id == 10 {
            out.code_bytes += payload;
        } else if sec.id == 11 {
            out.asset_bytes += payload;
        } else if let Some(custom_name) = sec.name.strip_prefix("custom:") {
            *out.custom_sections
                .entry(format!("core:{custom_name}"))
                .or_default() += payload;
            if is_debug_custom_section(custom_name) {
                out.debug_bytes += payload;
            } else if is_metadata_custom_section(custom_name) {
                out.container_bytes += payload;
            } else {
                out.asset_bytes += payload;
            }
        } else {
            out.container_bytes += payload;
        }
        folded += payload;
    }
    let expected = core.raw_bytes as u64;
    if folded != expected {
        return Err(format!(
            "embedded core module reconciliation mismatch: folded={folded} != raw={expected}"
        ));
    }
    Ok(())
}

/// Returns `true` when a Wasm custom section name represents debug or symbol info.
pub(crate) fn is_debug_custom_section(name: &str) -> bool {
    name == "name"
        || name == "component-name"
        || name == "sourceMappingURL"
        || name.starts_with(".debug")
        || name.starts_with("dwarf")
        || name.starts_with("external_debug_info")
}

/// Returns `true` when a Wasm custom section name represents toolchain metadata.
pub(crate) fn is_metadata_custom_section(name: &str) -> bool {
    name == "producers" || name == "target_features" || name == "tool-conventions"
}

fn read_leb_u32(bytes: &[u8], mut pos: usize) -> Result<(u32, usize), String> {
    let mut result = 0u32;
    let mut shift = 0u32;
    for _ in 0..5 {
        let Some(&byte) = bytes.get(pos) else {
            return Err(format!("unexpected EOF reading LEB128 at offset {pos}"));
        };
        pos += 1;
        let low = u32::from(byte & 0x7f);
        if shift == 28 && low > 0x0f {
            return Err(format!("overflowing LEB128 u32 at offset {}", pos - 1));
        }
        result |= low << shift;
        if (byte & 0x80) == 0 {
            return Ok((result, pos));
        }
        shift += 7;
    }
    Err(format!("LEB128 u32 exceeded 5 bytes near offset {pos}"))
}

fn read_utf8_name(bytes: &[u8], pos: usize) -> Result<(String, usize), String> {
    let (len, start) = read_leb_u32(bytes, pos)?;
    let end = start
        .checked_add(len as usize)
        .ok_or_else(|| "overflowing UTF-8 name length in component custom section".to_owned())?;
    let slice = bytes
        .get(start..end)
        .ok_or_else(|| format!("component custom section name out of bounds ({len} bytes)"))?;
    let text = std::str::from_utf8(slice)
        .map_err(|_| "invalid UTF-8 in component custom section name".to_owned())?;
    Ok((text.to_owned(), end))
}
