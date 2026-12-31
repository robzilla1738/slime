//! Cross-backend shader integrity, reflection validation, and SHA-256 hash records.
//!
//! Validates WGSL, SPIR-V binary structure, MSL slots/safe-math pragma, HLSL entry
//! points, optional WebGL2 GLSL ES 3.00 outputs, and optional direct PTX text against
//! the canonical [`BindingManifest`]. Any mismatch fails with
//! [`GpuErrorKind::ShaderInvalid`] (`E_GPU_SHADER_INVALID`).

use std::collections::BTreeSet;

use spirv::Op;

use crate::error::{GpuError, GpuErrorKind};
use crate::hash::{sha256_hex, sha256_u32_le_hex};
use crate::CompiledGpuBundle;

const SPIRV_MAGIC: u32 = 0x0723_0203;

/// Reproducible SHA-256 hash and reflection fingerprint for a compiled shader bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderReflectionRecord {
    /// Logical module name.
    pub module_name: String,
    /// SHA-256 digest of the canonical binding manifest JSON.
    pub layout_hash: String,
    /// SHA-256 digest of emitted WGSL text.
    pub wgsl_hash: String,
    /// SHA-256 digest of emitted SPIR-V little-endian binary bytes.
    pub spirv_hash: String,
    /// SHA-256 digest of emitted MSL source text.
    pub msl_hash: String,
    /// SHA-256 digest of emitted HLSL source text.
    pub hlsl_hash: String,
    /// Optional SHA-256 digest of emitted direct PTX text.
    pub ptx_hash: Option<String>,
    /// Optional SHA-256 digests of emitted WebGL2 GLSL ES 3.00 shader units.
    pub glsl_es_hashes: Vec<(String, String)>,
    /// Validated entry-point count.
    pub entry_count: usize,
    /// Validated binding slot count across uniforms, storage buffers, and handles.
    pub binding_count: usize,
}

fn push_json_str(out: &mut String, s: &str) {
    use std::fmt::Write as _;
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn strip_c_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
        } else {
            let ch = src[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn has_func_decl_token(src: &str, name: &str) -> bool {
    let mut offset = 0usize;
    while let Some(rel) = src[offset..].find(name) {
        let pos = offset + rel;
        let before_ok = pos == 0
            || !src[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let after = &src[pos + name.len()..];
        let after_trimmed = after.trim_start();
        if before_ok && after_trimmed.starts_with('(') {
            return true;
        }
        offset = pos + name.len();
    }
    false
}

impl ShaderReflectionRecord {
    /// Serialize this provenance record as compact JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(512);
        out.push_str("{\"module\":");
        push_json_str(&mut out, &self.module_name);
        out.push_str(",\"layout_sha256\":");
        push_json_str(&mut out, &self.layout_hash);
        out.push_str(",\"wgsl_sha256\":");
        push_json_str(&mut out, &self.wgsl_hash);
        out.push_str(",\"spirv_sha256\":");
        push_json_str(&mut out, &self.spirv_hash);
        out.push_str(",\"msl_sha256\":");
        push_json_str(&mut out, &self.msl_hash);
        out.push_str(",\"hlsl_sha256\":");
        push_json_str(&mut out, &self.hlsl_hash);
        out.push_str(",\"ptx_sha256\":");
        match &self.ptx_hash {
            Some(h) => push_json_str(&mut out, h),
            None => out.push_str("null"),
        }
        out.push_str(",\"glsl_es_sha256\":[");
        for (i, (f, h)) in self.glsl_es_hashes.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"file\":");
            push_json_str(&mut out, f);
            out.push_str(",\"sha256\":");
            push_json_str(&mut out, h);
            out.push('}');
        }
        out.push_str(&format!(
            "],\"entry_count\":{},\"binding_count\":{}}}",
            self.entry_count, self.binding_count
        ));
        out
    }
}

/// Validate SPIR-V word stream header, instruction framing, bounds, and entry points.
pub fn validate_spirv_words(
    words: &[u32],
    expected_entries: &[&str],
) -> Result<Vec<String>, GpuError> {
    if words.len() < 5 {
        return Err(GpuError::with_context(
            GpuErrorKind::ShaderInvalid,
            "spirv",
            format!("SPIR-V stream truncated ({} words < 5)", words.len()),
        ));
    }
    if words[0] != SPIRV_MAGIC {
        return Err(GpuError::with_context(
            GpuErrorKind::ShaderInvalid,
            "spirv",
            format!("invalid SPIR-V magic 0x{:08x} (expected 0x{SPIRV_MAGIC:08x})", words[0]),
        ));
    }
    if !(0x0001_0000..=0x0001_0600).contains(&words[1]) {
        return Err(GpuError::with_context(
            GpuErrorKind::ShaderInvalid,
            "spirv",
            format!("invalid SPIR-V version 0x{:08x} (expected 1.0..=1.6)", words[1]),
        ));
    }
    let bound = words[3];
    if bound == 0 {
        return Err(GpuError::with_context(
            GpuErrorKind::ShaderInvalid,
            "spirv",
            "SPIR-V id bound must be non-zero",
        ));
    }
    if words[4] != 0 {
        return Err(GpuError::with_context(
            GpuErrorKind::ShaderInvalid,
            "spirv",
            format!("invalid SPIR-V reserved schema word {} (must be 0)", words[4]),
        ));
    }

    let mut pos = 5usize;
    let mut found_entries = Vec::new();
    while pos < words.len() {
        let header = words[pos];
        let wc = (header >> 16) as usize;
        let op_raw = header & 0xffff;
        if wc == 0 || pos + wc > words.len() {
            return Err(GpuError::with_context(
                GpuErrorKind::ShaderInvalid,
                "spirv",
                format!("malformed SPIR-V instruction at word {pos}: word_count={wc}"),
            ));
        }
        let op = Op::from_u32(op_raw).ok_or_else(|| {
            GpuError::with_context(
                GpuErrorKind::ShaderInvalid,
                "spirv",
                format!("unknown SPIR-V opcode {op_raw} at word {pos}"),
            )
        })?;
        let check_id = |id: u32, label: &str| -> Result<(), GpuError> {
            if id == 0 || id >= bound {
                return Err(GpuError::with_context(
                    GpuErrorKind::ShaderInvalid,
                    "spirv",
                    format!("SPIR-V {label} id {id} out of bound {bound} at word {pos}"),
                ));
            }
            Ok(())
        };
        match op {
            Op::EntryPoint => {
                if wc < 4 {
                    return Err(GpuError::with_context(
                        GpuErrorKind::ShaderInvalid,
                        "spirv",
                        "truncated OpEntryPoint instruction",
                    ));
                }
                check_id(words[pos + 2], "entry-point")?;
                let bytes: Vec<u8> = words[pos + 3..pos + wc]
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .take_while(|&b| b != 0)
                    .collect();
                let name = String::from_utf8(bytes).map_err(|_| {
                    GpuError::with_context(
                        GpuErrorKind::ShaderInvalid,
                        "spirv",
                        "OpEntryPoint name is not valid UTF-8",
                    )
                })?;
                found_entries.push(name);
            }
            Op::Function | Op::Variable if wc >= 3 => {
                check_id(words[pos + 1], "result-type")?;
                check_id(words[pos + 2], "result")?;
            }
            Op::Name | Op::Decorate if wc >= 2 => {
                check_id(words[pos + 1], "target")?;
            }
            _ => {}
        }
        pos += wc;
    }

    let found_set: BTreeSet<&str> = found_entries.iter().map(String::as_str).collect();
    let expected_set: BTreeSet<&str> = expected_entries.iter().copied().collect();
    for expected in &expected_set {
        if !found_set.contains(expected) {
            return Err(GpuError::with_context(
                GpuErrorKind::ShaderInvalid,
                "spirv",
                format!("SPIR-V missing manifest entry point `{expected}`"),
            ));
        }
    }
    for extra in &found_set {
        if !expected_set.contains(extra) {
            return Err(GpuError::with_context(
                GpuErrorKind::ShaderInvalid,
                "spirv",
                format!("SPIR-V contains unexpected entry point `{extra}` not in manifest"),
            ));
        }
    }
    Ok(found_entries)
}

/// Validate direct PTX output header, entry points, brace balance, register
/// declarations, branch targets, and forbidden non-PTX-8.0 encodings.
pub fn validate_ptx_text(ptx: &str, expected_entries: &[&str]) -> Result<(), GpuError> {
    let invalid = |msg: String| GpuError::with_context(GpuErrorKind::ShaderInvalid, "ptx", msg);
    let code = strip_c_comments(ptx);
    if !code.contains(".version ") || !code.contains(".target sm_") || !code.contains(".address_size 64") {
        return Err(invalid(
            "PTX missing required .version / .target sm_* / .address_size 64 header".into(),
        ));
    }
    for entry in expected_entries {
        let marker = format!(".visible .entry {entry}(");
        if !code.contains(&marker) {
            return Err(invalid(format!("PTX missing entry point `{entry}`")));
        }
    }
    for bad in [".global.f16", ".shared.f16", "selp.f16"] {
        if code.contains(bad) {
            return Err(invalid(format!("PTX contains invalid f16 opcode token `{bad}`")));
        }
    }
    let bytes = code.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        let prev_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if prev_ok && bytes[i] == b'0' && bytes[i + 1] == b'H' && bytes[i + 2].is_ascii_hexdigit() {
            return Err(invalid("PTX contains invalid `0H` half-float literal syntax".into()));
        }
    }
    let mut depth = 0usize;
    let mut body_start = None;
    for (idx, ch) in code.char_indices() {
        match ch {
            '{' => {
                if depth == 0 {
                    body_start = Some(idx + 1);
                }
                depth += 1;
            }
            '}' => {
                if depth == 0 {
                    return Err(invalid("PTX has unmatched closing brace `}`".into()));
                }
                depth -= 1;
                if depth == 0 {
                    if let Some(start) = body_start.take() {
                        validate_ptx_body(&code[start..idx])?;
                    }
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(invalid("PTX has unclosed opening brace `{`".into()));
    }
    Ok(())
}

fn validate_ptx_body(body: &str) -> Result<(), GpuError> {
    let invalid = |msg: String| GpuError::with_context(GpuErrorKind::ShaderInvalid, "ptx", msg);
    let mut declared = BTreeSet::new();
    let mut defined_labels = BTreeSet::new();
    let mut branch_targets = Vec::new();
    let mut used_regs = Vec::new();

    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix(".reg") {
            let rest = rest.trim_start();
            if let Some(after_ty) = rest.strip_prefix('.').and_then(|s| s.split_once(char::is_whitespace)) {
                for decl in after_ty.1.trim_end_matches(';').split(',') {
                    let name = decl.trim();
                    if let Some(r) = name.strip_prefix('%') {
                        if let Some((base, count_part)) = r.split_once('<') {
                            let Some(num_str) = count_part.strip_suffix('>') else {
                                return Err(invalid(format!("malformed parameterized register declaration `{name}`")));
                            };
                            let count: usize = num_str.parse().map_err(|_| {
                                invalid(format!("invalid parameterized register count in `{name}`"))
                            })?;
                            if count == 0 || count > 65_536 {
                                return Err(invalid(format!("parameterized register count out of range in `{name}`")));
                            }
                            for idx in 0..count {
                                declared.insert(format!("{base}{idx}"));
                            }
                        } else {
                            declared.insert(r.split('.').next().unwrap_or(r).to_owned());
                        }
                    }
                }
            }
            continue;
        }
        if line.starts_with('.') {
            continue;
        }
        if let Some(lbl) = line.strip_suffix(':') {
            if !lbl.is_empty() && lbl.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                defined_labels.insert(lbl.to_owned());
                continue;
            }
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for (i, tok) in tokens.iter().enumerate() {
            if *tok == "bra" || tok.starts_with("bra.") {
                if let Some(next) = tokens.get(i + 1) {
                    let target = next.trim_end_matches(';');
                    if !target.is_empty() {
                        branch_targets.push(target.to_owned());
                    }
                }
            }
        }
        let mut chars = line.char_indices().peekable();
        while let Some((pos, ch)) = chars.next() {
            if ch == '%' {
                let start = pos + 1;
                let mut end = start;
                while let Some(&(next_pos, next_ch)) = chars.peek() {
                    if next_ch.is_ascii_alphanumeric() || next_ch == '_' {
                        end = next_pos + next_ch.len_utf8();
                        chars.next();
                    } else {
                        break;
                    }
                }
                if end > start {
                    used_regs.push(&line[start..end]);
                }
            }
        }
    }

    for reg in used_regs {
        if matches!(
            reg,
            "tid" | "ctaid" | "nctaid" | "ntid" | "laneid" | "warpsize" | "warpid" | "nwarpid"
        ) {
            continue;
        }
        if !declared.contains(reg) {
            return Err(invalid(format!("PTX uses undeclared register `%{reg}`")));
        }
    }
    for target in branch_targets {
        if !defined_labels.contains(&target) {
            return Err(invalid(format!("PTX branches to undefined label `{target}`")));
        }
    }
    Ok(())
}

/// Validate reflection consistency across all emitted backends in `bundle` and compute SHA-256 digests.
pub fn validate_bundle_reflection(
    bundle: &CompiledGpuBundle,
    ptx: Option<&str>,
    glsl_es: Option<&[crate::GlslEsShader]>,
) -> Result<ShaderReflectionRecord, GpuError> {
    let manifest_entries: Vec<&str> = bundle
        .manifest
        .entry_points
        .iter()
        .map(|e| e.shader_name.as_str())
        .collect();

    // 1. Validate WGSL re-parse & entry count (strip WebGPU `enable subgroups;` for Naga 24 parser).
    let wgsl_for_naga = bundle
        .shaders
        .wgsl
        .strip_prefix("enable subgroups;\n")
        .unwrap_or(&bundle.shaders.wgsl);
    let reparsed = naga::front::wgsl::parse_str(wgsl_for_naga).map_err(|e| {
        GpuError::with_context(
            GpuErrorKind::ShaderInvalid,
            "wgsl",
            e.emit_to_string(wgsl_for_naga),
        )
    })?;
    if reparsed.entry_points.len() != bundle.manifest.entry_points.len() {
        return Err(GpuError::with_context(
            GpuErrorKind::ShaderInvalid,
            "wgsl",
            "WGSL entry point count disagrees with manifest",
        ));
    }

    // 2. Validate SPIR-V binary framing + entry points.
    validate_spirv_words(&bundle.shaders.spirv_words, &manifest_entries)?;

    // 3. Validate MSL safe-math pragma, entry names, and slot bounds (< 30).
    if !bundle.shaders.msl.contains("#pragma METAL fp math_mode(safe)") {
        return Err(GpuError::with_context(
            GpuErrorKind::ShaderInvalid,
            "msl",
            "MSL missing safe floating-point pragma",
        ));
    }
    let msl_code = strip_c_comments(&bundle.shaders.msl);
    let hlsl_code = strip_c_comments(&bundle.shaders.hlsl);
    for entry in &bundle.manifest.entry_points {
        if !has_func_decl_token(&msl_code, &entry.msl_name) {
            return Err(GpuError::with_context(
                GpuErrorKind::ShaderInvalid,
                "msl",
                format!("MSL missing reflected entry symbol `{}`", entry.msl_name),
            ));
        }
        if !has_func_decl_token(&hlsl_code, &entry.hlsl_name) {
            return Err(GpuError::with_context(
                GpuErrorKind::ShaderInvalid,
                "hlsl",
                format!("HLSL missing reflected entry symbol `{}`", entry.hlsl_name),
            ));
        }
    }
    for mb in &bundle.manifest.metal_bindings {
        if mb.namespace == "buffer" && mb.slot >= 30 {
            return Err(GpuError::with_context(
                GpuErrorKind::ShaderInvalid,
                "msl",
                format!("Metal buffer slot {} collides with sizes buffer slot 30", mb.slot),
            ));
        }
    }

    // 4. Optional direct PTX check (compute entries only).
    let ptx_hash = if let Some(text) = ptx {
        let compute_entries: Vec<&str> = bundle
            .manifest
            .entry_points
            .iter()
            .filter(|e| e.stage == "compute")
            .map(|e| e.source_name.as_str())
            .collect();
        validate_ptx_text(text, &compute_entries)?;
        Some(sha256_hex(text.as_bytes()))
    } else {
        None
    };

    // 5. Optional WebGL2 GLSL ES 3.00 check.
    let mut glsl_es_hashes = Vec::new();
    if let Some(units) = glsl_es {
        if units.is_empty() {
            return Err(GpuError::with_context(
                GpuErrorKind::ShaderInvalid,
                "webgl2",
                "empty GLSL ES shader export",
            ));
        }
        for unit in units {
            if !unit.source.starts_with("#version 300 es") || !unit.source.contains("void main()") {
                return Err(GpuError::with_context(
                    GpuErrorKind::ShaderInvalid,
                    "webgl2",
                    format!("invalid GLSL ES 3.00 shader `{}`", unit.file),
                ));
            }
            glsl_es_hashes.push((unit.file.clone(), sha256_hex(unit.source.as_bytes())));
        }
    }

    let layout_json = bundle.manifest.to_json();
    let binding_count = bundle.manifest.uniforms.len()
        + bundle.manifest.storage_columns.len()
        + bundle.manifest.resources.len();

    Ok(ShaderReflectionRecord {
        module_name: bundle.manifest.module_name.clone(),
        layout_hash: sha256_hex(layout_json.as_bytes()),
        wgsl_hash: sha256_hex(bundle.shaders.wgsl.as_bytes()),
        spirv_hash: sha256_u32_le_hex(&bundle.shaders.spirv_words),
        msl_hash: sha256_hex(bundle.shaders.msl.as_bytes()),
        hlsl_hash: sha256_hex(bundle.shaders.hlsl.as_bytes()),
        ptx_hash,
        glsl_es_hashes,
        entry_count: bundle.manifest.entry_points.len(),
        binding_count,
    })
}
