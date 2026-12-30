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

impl ShaderReflectionRecord {
    /// Serialize this provenance record as compact JSON.
    pub fn to_json(&self) -> String {
        let ptx = match &self.ptx_hash {
            Some(h) => format!("\"{h}\""),
            None => "null".into(),
        };
        let glsl = self
            .glsl_es_hashes
            .iter()
            .map(|(f, h)| format!("{{\"file\":\"{f}\",\"sha256\":\"{h}\"}}"))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"module\":\"{}\",\"layout_sha256\":\"{}\",\"wgsl_sha256\":\"{}\",\"spirv_sha256\":\"{}\",\"msl_sha256\":\"{}\",\"hlsl_sha256\":\"{}\",\"ptx_sha256\":{ptx},\"glsl_es_sha256\":[{glsl}],\"entry_count\":{},\"binding_count\":{}}}",
            self.module_name,
            self.layout_hash,
            self.wgsl_hash,
            self.spirv_hash,
            self.msl_hash,
            self.hlsl_hash,
            self.entry_count,
            self.binding_count,
        )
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
    let bound = words[3];
    if bound == 0 {
        return Err(GpuError::with_context(
            GpuErrorKind::ShaderInvalid,
            "spirv",
            "SPIR-V id bound must be non-zero",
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
        if op == Op::EntryPoint {
            if wc < 4 {
                return Err(GpuError::with_context(
                    GpuErrorKind::ShaderInvalid,
                    "spirv",
                    "truncated OpEntryPoint instruction",
                ));
            }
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
        pos += wc;
    }

    let found_set: BTreeSet<&str> = found_entries.iter().map(String::as_str).collect();
    for expected in expected_entries {
        if !found_set.contains(expected) {
            return Err(GpuError::with_context(
                GpuErrorKind::ShaderInvalid,
                "spirv",
                format!("SPIR-V missing manifest entry point `{expected}`"),
            ));
        }
    }
    Ok(found_entries)
}

/// Validate direct PTX output header, address size, and `.visible .entry` declarations.
pub fn validate_ptx_text(ptx: &str, expected_entries: &[&str]) -> Result<(), GpuError> {
    if !ptx.contains(".version ") || !ptx.contains(".target sm_") || !ptx.contains(".address_size 64") {
        return Err(GpuError::with_context(
            GpuErrorKind::ShaderInvalid,
            "ptx",
            "PTX missing required .version / .target sm_* / .address_size 64 header",
        ));
    }
    for entry in expected_entries {
        let marker = format!(".visible .entry {entry}(");
        if !ptx.contains(&marker) {
            return Err(GpuError::with_context(
                GpuErrorKind::ShaderInvalid,
                "ptx",
                format!("PTX missing entry point `{entry}`"),
            ));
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
    for entry in &bundle.manifest.entry_points {
        if !bundle.shaders.msl.contains(&entry.msl_name) {
            return Err(GpuError::with_context(
                GpuErrorKind::ShaderInvalid,
                "msl",
                format!("MSL missing reflected entry symbol `{}`", entry.msl_name),
            ));
        }
        if !bundle.shaders.hlsl.contains(&entry.hlsl_name) {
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
