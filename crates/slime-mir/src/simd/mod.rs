//! `@lanes` SIMD kernel metadata retained on MIR modules for vectorizing backends.

use crate::types::{FuncId, Type};
use crate::{Function, MirDiagnostic, Module};

/// Validated `@lanes` lowering metadata attached to a pure scalar MIR function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanesMetadata {
    /// Requested vector register width in bits (`0` = scalar, `128`, `256`, `512`).
    pub width_bits: Option<u32>,
    /// Requested explicit lane count (`1..=1024`).
    pub lanes: Option<u32>,
    /// Distinct non-boolean scalar element bit widths observed in params and return type.
    pub elem_bits: Vec<u32>,
}

/// Bit width of a scalar MIR register type supported in `@lanes` kernels.
///
/// Narrow source integers (`i8`/`u8`/`i16`/`u16`) are widened to `I32`/`U32` in MIR;
/// callers preserve exact source element bit widths in [`LanesMetadata::elem_bits`].
pub fn lane_scalar_type_bits(ty: &Type) -> Option<u32> {
    match ty {
        Type::Bool => Some(1),
        Type::I32 | Type::U32 | Type::F32 => Some(32),
        Type::I64 | Type::U64 | Type::F64 => Some(64),
        _ => None,
    }
}

/// Validates a single `@lanes` function's MIR signature, purity, and width/lane compatibility.
pub fn validate_lanes_metadata(func: &Function, meta: &LanesMetadata) -> Result<(), String> {
    if func.extern_c.is_some() {
        return Err(format!("`@lanes` function `{}` cannot be `extern \"c\"`", func.name));
    }
    if !func.needs.is_empty() {
        return Err(format!(
            "`@lanes` function `{}` must be pure (found capabilities: {:?})",
            func.name, func.needs
        ));
    }
    if func.param_count == 0 {
        return Err(format!(
            "`@lanes` function `{}` must take at least one scalar parameter",
            func.name
        ));
    }
    if let Some(width) = meta.width_bits {
        if !matches!(width, 0 | 128 | 256 | 512) {
            return Err(format!(
                "`@lanes` function `{}` has unsupported width `{width}`",
                func.name
            ));
        }
    }
    if let Some(lanes) = meta.lanes {
        if lanes == 0 || lanes > 1024 {
            return Err(format!(
                "`@lanes` function `{}` has unsupported lane count `{lanes}`",
                func.name
            ));
        }
    }
    let mut elem_bits = Vec::new();
    for local in func.locals.iter().take(func.param_count) {
        let Some(bits) = lane_scalar_type_bits(&local.ty) else {
            return Err(format!(
                "`@lanes` function `{}` parameter `{}` must be a scalar primitive, found {:?}",
                func.name, local.name, local.ty
            ));
        };
        if bits >= 8 && !elem_bits.contains(&bits) {
            elem_bits.push(bits);
        }
    }
    let Some(ret_bits) = lane_scalar_type_bits(&func.ret_ty) else {
        return Err(format!(
            "`@lanes` function `{}` return type must be a scalar primitive, found {:?}",
            func.name, func.ret_ty
        ));
    };
    if ret_bits >= 8 && !elem_bits.contains(&ret_bits) {
        elem_bits.push(ret_bits);
    }
    if let (Some(width), Some(lanes)) = (meta.width_bits, meta.lanes) {
        if width > 0 {
            let check_bits = if meta.elem_bits.is_empty() {
                &elem_bits
            } else {
                &meta.elem_bits
            };
            for &bits in check_bits {
                if lanes.saturating_mul(bits) != width {
                    return Err(format!(
                        "`@lanes(width = {width}, lanes = {lanes})` mismatches {bits}-bit element in `{}`",
                        func.name
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Validates all `@lanes` metadata entries recorded on `module`.
pub(crate) fn check_lanes_metadata(module: &Module) -> Result<(), Vec<MirDiagnostic>> {
    let mut diags = Vec::new();
    for (&fid, meta) in &module.lanes_metadata {
        let Some(func) = module.functions.get(fid.index()) else {
            diags.push(MirDiagnostic::error(
                "E0216",
                format!("`@lanes` metadata references missing function id {}", fid.0),
                crate::Span::synthetic(),
            ));
            continue;
        };
        if let Err(msg) = validate_lanes_metadata(func, meta) {
            diags.push(MirDiagnostic::error("E0216", msg, func.span));
        }
    }
    if diags.is_empty() {
        Ok(())
    } else {
        Err(diags)
    }
}

/// Looks up validated `@lanes` metadata for `func_id`.
pub fn lanes_metadata_for(module: &Module, func_id: FuncId) -> Option<&LanesMetadata> {
    module.lanes_metadata.get(&func_id)
}
