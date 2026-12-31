//! Compile-time typed register binding generator from CMSIS-SVD vendor files.
//!
//! Parses and validates vendor SVD XML without external dependencies or unsafe
//! code, enforcing access permissions (`read-only`, `write-only`, `read-write`,
//! `writeOnce`, `read-writeOnce`), reserved/W1C masks, peripheral address bounds,
//! field overlap checks, Xtensa LX6/LX7 32-bit word-aligned MMIO rules, and
//! `@linear` single-owner peripheral tokens.

#![forbid(unsafe_code)]

mod emit_c;
mod emit_manifest;
mod emit_slime;
mod model;
mod sha256;
mod svd;
mod xml;

pub use emit_c::emit_c_header;
pub use emit_manifest::emit_manifest_json;
pub use emit_slime::{emit_slime, SlimeEmitOptions};
pub use model::{
    is_valid_ident, mask_for_width, to_pascal_case, to_snake_case, validate_device, Access,
    BindError, ChipFamily, Device, EnumValue, Field, Interrupt, ModifiedWriteValues, Peripheral,
    ReadAction, Register,
};
pub use sha256::sha256_hex;
pub use svd::{parse_svd, parse_svd_u64};
pub use xml::{parse_xml, Element, XmlError, XmlPos};

/// Complete set of generated artifacts for one vendor SVD file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedBundle {
    /// Canonical lowercase SHA-256 hex digest of the input SVD bytes.
    pub svd_sha256: String,
    /// Validated device model.
    pub device: Device,
    /// Generated untrusted `@no_alloc` Slime 0.5 register bindings.
    pub slime_source: String,
    /// Generated freestanding C11 volatile MMIO header with `_Static_assert` checks.
    pub c_header: String,
    /// Deterministic JSON peripheral/target manifest.
    pub manifest_json: String,
}

/// Parse, validate, and emit Slime, C11, and JSON outputs from a CMSIS-SVD XML string.
pub fn generate_bundle(
    svd_xml: &str,
    family: ChipFamily,
    opts: &SlimeEmitOptions,
) -> Result<GeneratedBundle, BindError> {
    let svd_sha256 = sha256_hex(svd_xml.as_bytes());
    let device = parse_svd(svd_xml)?;
    validate_device(&device, family)?;
    let slime_source = emit_slime(&device, family, &svd_sha256, opts);
    let c_header = emit_c_header(&device, family, &svd_sha256);
    let manifest_json = emit_manifest_json(&device, family, &svd_sha256);
    Ok(GeneratedBundle {
        svd_sha256,
        device,
        slime_source,
        c_header,
        manifest_json,
    })
}
