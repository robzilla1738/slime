//! Syntactic parsing and validation helpers for `@lanes` kernels, vector shapes,
//! masks, and compile-time shuffle/permute indices.
//!
//! Zero-cost when unused: modules without `@lanes` pay no runtime or lowering overhead.

use crate::ast::{
    AttrArgOp, Attribute, Expr, ExprKind, FnItem, Item, ItemKind, Literal, ParamMode, TypeExpr,
    TypeKind,
};
use slime_diagnostics::{Diagnostic, Span};

/// Maximum compile-time lane count accepted by `@lanes(lanes = N)`.
pub const MAX_EXPLICIT_LANES: u32 = 1024;

/// Validated arguments extracted from a `@lanes` attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LanesAttr {
    /// Optional requested vector register width in bits (`0` = scalar, `128`, `256`, `512`).
    pub width_bits: Option<u32>,
    /// Optional explicit lane count (`1..=1024`).
    pub lanes: Option<u32>,
    /// Source span of the `@lanes` attribute.
    pub span: Span,
}

/// Returns `true` if `attrs` contains a `@lanes` attribute.
pub fn has_lanes_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| attr.name.name == "lanes")
}

fn lane_err(msg: impl Into<String>, span: Span, label: impl Into<String>) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(msg)
            .with_code("E0216")
            .with_primary(span, label),
    )
}

/// Parses and validates a single `@lanes` attribute.
///
/// Accepted forms:
/// - `@lanes`
/// - `@lanes(width = 128|256|512|0)`
/// - `@lanes(lanes = N)` where `1 <= N <= 1024`
/// - `@lanes(width = ..., lanes = ...)`
pub fn parse_lanes_attr(attr: &Attribute) -> Result<LanesAttr, Box<Diagnostic>> {
    if attr.name.name != "lanes" {
        return Err(lane_err(
            format!("expected `@lanes`, found `@{}`", attr.name.name),
            attr.span,
            "expected `@lanes`",
        ));
    }
    if attr.has_parens && attr.args.is_empty() {
        return Err(lane_err(
            "`@lanes()` cannot have empty parentheses",
            attr.span,
            "remove `()` or specify `width = ...` / `lanes = ...`",
        ));
    }

    let mut out = LanesAttr {
        width_bits: None,
        lanes: None,
        span: attr.span,
    };

    for arg in &attr.args {
        let Some(name) = &arg.name else {
            return Err(lane_err(
                "`@lanes` arguments must be named (`width = ...` or `lanes = ...`)",
                arg.span,
                "expected `width = ...` or `lanes = ...`",
            ));
        };
        if arg.op != Some(AttrArgOp::Assign) {
            return Err(lane_err(
                "`@lanes` arguments require `=`",
                arg.span,
                "use `=` assignment syntax",
            ));
        }
        let Some(value) = expr_as_u32(&arg.value) else {
            return Err(lane_err(
                format!(
                    "`@lanes({} = ...)` requires an unsigned integer literal",
                    name.name
                ),
                arg.value.span,
                "expected non-negative integer literal",
            ));
        };
        match name.name.as_str() {
            "width" => {
                if out.width_bits.is_some() {
                    return Err(lane_err(
                        "duplicate `width` argument in `@lanes`",
                        arg.span,
                        "duplicate `width`",
                    ));
                }
                if !matches!(value, 0 | 128 | 256 | 512) {
                    return Err(lane_err(
                        format!(
                            "unsupported `@lanes` width `{value}` (expected `0`, `128`, `256`, or `512`)"
                        ),
                        arg.value.span,
                        "expected 0, 128, 256, or 512",
                    ));
                }
                out.width_bits = Some(value);
            }
            "lanes" => {
                if out.lanes.is_some() {
                    return Err(lane_err(
                        "duplicate `lanes` argument in `@lanes`",
                        arg.span,
                        "duplicate `lanes`",
                    ));
                }
                if value == 0 || value > MAX_EXPLICIT_LANES {
                    return Err(lane_err(
                        format!(
                            "unsupported `@lanes` count `{value}` (expected `1..={MAX_EXPLICIT_LANES}`)"
                        ),
                        arg.value.span,
                        format!("expected integer in 1..={MAX_EXPLICIT_LANES}"),
                    ));
                }
                out.lanes = Some(value);
            }
            other => {
                return Err(lane_err(
                    format!(
                        "unknown `@lanes` argument `{other}` (expected `width` or `lanes`)"
                    ),
                    name.span,
                    "unknown `@lanes` option",
                ));
            }
        }
    }

    Ok(out)
}

/// Returns `true` if `name` is a scalar primitive supported inside `@lanes` signatures.
pub fn is_supported_lane_scalar(name: &str) -> bool {
    matches!(
        name,
        "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "f32" | "f64" | "bool"
    )
}

/// Returns the bit width of a supported `@lanes` scalar primitive name, if recognized.
pub fn lane_scalar_bits(name: &str) -> Option<u32> {
    match name {
        "bool" => Some(1),
        "i8" | "u8" => Some(8),
        "i16" | "u16" => Some(16),
        "i32" | "u32" | "f32" => Some(32),
        "i64" | "u64" | "f64" => Some(64),
        _ => None,
    }
}

/// Checks whether a syntactic `@lanes` item has a valid function shape and scalar signature.
pub fn validate_lanes_item(item: &Item, attr: &Attribute) -> Result<LanesAttr, Box<Diagnostic>> {
    let parsed = parse_lanes_attr(attr)?;
    let ItemKind::Fn(fn_item) = &item.kind else {
        return Err(lane_err(
            "`@lanes` may only be applied to a function",
            item.span,
            "expected `fn` item",
        ));
    };
    validate_lanes_fn(fn_item, parsed)
}

/// Validates a function signature targeted by `@lanes`.
pub fn validate_lanes_fn(f: &FnItem, attr: LanesAttr) -> Result<LanesAttr, Box<Diagnostic>> {
    if f.body.is_none() {
        return Err(lane_err(
            "`@lanes` function must have a body",
            f.name.span,
            "missing function body",
        ));
    }
    if !f.generics.is_empty() {
        return Err(lane_err(
            "`@lanes` functions cannot declare generic parameters directly",
            f.name.span,
            "remove generic parameters from `@lanes` function",
        ));
    }
    if f.params.is_empty() {
        return Err(lane_err(
            "`@lanes` function must take at least one scalar lane parameter",
            f.name.span,
            "add at least one parameter",
        ));
    }
    if f.needs.is_some() {
        return Err(lane_err(
            "`@lanes` functions must be pure and cannot declare a `uses { ... }` clause",
            f.name.span,
            "remove capability effects from `@lanes` function",
        ));
    }

    let mut elem_bits: Vec<u32> = Vec::new();
    for param in &f.params {
        if param.mode != ParamMode::Read {
            return Err(lane_err(
                "`@lanes` parameters must be passed by value (read-only)",
                param.span,
                "remove `mut` or `take`",
            ));
        }
        let Some(param_ty) = &param.ty else {
            return Err(lane_err(
                "`@lanes` parameter must declare an explicit scalar primitive type",
                param.span,
                "add scalar type annotation",
            ));
        };
        let scalar = type_scalar_name(param_ty).filter(|n| is_supported_lane_scalar(n));
        let Some(name) = scalar else {
            return Err(lane_err(
                "`@lanes` parameter must have a scalar primitive type",
                param_ty.span,
                "expected i8/u8/i16/u16/i32/u32/i64/u64/f32/f64/bool",
            ));
        };
        if let Some(bits) = lane_scalar_bits(name).filter(|&b| b >= 8) {
            if !elem_bits.contains(&bits) {
                elem_bits.push(bits);
            }
        }
    }

    let Some(ret_ty) = &f.ret else {
        return Err(lane_err(
            "`@lanes` function must declare a scalar return type",
            f.name.span,
            "add `-> T` scalar return type",
        ));
    };
    let Some(ret_name) = type_scalar_name(ret_ty).filter(|n| is_supported_lane_scalar(n)) else {
        return Err(lane_err(
            "`@lanes` return type must be a scalar primitive type",
            ret_ty.span,
            "expected i8/u8/i16/u16/i32/u32/i64/u64/f32/f64/bool",
        ));
    };
    if let Some(ret_bits) = lane_scalar_bits(ret_name).filter(|&b| b >= 8) {
        if !elem_bits.contains(&ret_bits) {
            elem_bits.push(ret_bits);
        }
    }

    if let (Some(width), Some(lanes)) = (attr.width_bits, attr.lanes) {
        if width > 0 {
            for bits in elem_bits {
                if lanes.saturating_mul(bits) != width {
                    return Err(lane_err(
                        format!(
                            "`@lanes(width = {width}, lanes = {lanes})` does not match {bits}-bit elements ({lanes} * {bits} = {} bits)",
                            lanes.saturating_mul(bits)
                        ),
                        attr.span,
                        "inconsistent `width` and `lanes`",
                    ));
                }
            }
        }
    }

    Ok(attr)
}

/// Validates compile-time shuffle/permute lane indices.
///
/// When `two_input` is `false` (`permute`), every index must satisfy `0 <= idx < lanes`.
/// When `two_input` is `true` (`shuffle`), every index must satisfy `0 <= idx < 2 * lanes`.
pub fn validate_shuffle_indices(
    lanes: usize,
    indices: &[i64],
    two_input: bool,
    span: Span,
) -> Result<Vec<u32>, Box<Diagnostic>> {
    if lanes == 0 {
        return Err(lane_err(
            "vector lane count must be at least 1",
            span,
            "zero-lane vector is invalid",
        ));
    }
    let upper = if two_input {
        lanes.saturating_mul(2)
    } else {
        lanes
    };
    let mut out = Vec::with_capacity(indices.len());
    for (pos, &idx) in indices.iter().enumerate() {
        if idx < 0 || (idx as usize) >= upper {
            let kind = if two_input { "shuffle" } else { "permute" };
            return Err(lane_err(
                format!(
                    "{kind} index `{idx}` at position {pos} is out of bounds for range 0..{upper}"
                ),
                span,
                format!("expected index in 0..{upper}"),
            ));
        }
        out.push(idx as u32);
    }
    Ok(out)
}

fn type_scalar_name(ty: &TypeExpr) -> Option<&str> {
    match &ty.kind {
        TypeKind::Path(p) => p
            .as_ident()
            .filter(|_| p.segments.len() == 1 && p.segments[0].generics.is_empty())
            .map(|id| id.name.as_str()),
        _ => None,
    }
}

fn expr_as_u32(expr: &Expr) -> Option<u32> {
    match &expr.kind {
        ExprKind::Literal(Literal::Int {
            text,
            base,
            suffix: None,
        }) => u32::from_str_radix(&text.replace('_', ""), base.radix()).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse;
    use slime_diagnostics::FileId;

    #[test]
    fn parses_shade_lanes_example_and_rejects_invalid_forms() {
        let src = r#"
@lanes
fn shade(depth: f32, light: f32) -> f32 {
    if depth > 1.0f32 { 0.0f32 } else { light * (1.0f32 - depth) }
}
"#;
        let parsed = parse(FileId(0), src);
        assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
        let item = &parsed.module.items[0];
        assert!(has_lanes_attr(&item.attrs));
        let ok = validate_lanes_item(item, &item.attrs[0]).expect("valid @lanes fn");
        assert_eq!(ok.width_bits, None);
        assert_eq!(ok.lanes, None);

        let sized = parse(
            FileId(1),
            "@lanes(width = 256, lanes = 8)\nfn k(x: f32) -> f32 { x + 1.0f32 }",
        );
        let attr = validate_lanes_item(&sized.module.items[0], &sized.module.items[0].attrs[0])
            .expect("valid sized @lanes");
        assert_eq!(attr.width_bits, Some(256));
        assert_eq!(attr.lanes, Some(8));

        let bad_cases = [
            "@lanes()\nfn k(x: f32) -> f32 { x }",
            "@lanes(width = 192)\nfn k(x: f32) -> f32 { x }",
            "@lanes(lanes = 0)\nfn k(x: f32) -> f32 { x }",
            "@lanes(lanes = 2048)\nfn k(x: f32) -> f32 { x }",
            "@lanes(width = 256, lanes = 4)\nfn k(x: f32) -> f32 { x }",
            "@lanes(width = 256, lanes = 8)\nfn mixed(a: i32, b: i64) -> i32 { a }",
            "@lanes(width = 256, lanes = 8)\nfn mixed_ret(a: i32) -> i64 { a }",
            "@lanes(foo = 1)\nfn k(x: f32) -> f32 { x }",
            "@lanes\nfn k(x: String) -> f32 { 0.0f32 }",
            "@lanes\nfn k(x: f32) { }",
            "@lanes\nstruct S { x: f32 }",
            "@lanes\nfn k<T>(x: f32) -> f32 { x }",
            "@lanes\nfn k(mut x: f32) -> f32 { x }",
        ];
        for bad in bad_cases {
            let p = parse(FileId(2), bad);
            let item = &p.module.items[0];
            assert!(
                validate_lanes_item(item, &item.attrs[0]).is_err(),
                "expected rejection for:\n{bad}"
            );
        }

        let sp = Span::new(FileId(0), 0, 0);
        assert_eq!(
            validate_shuffle_indices(4, &[0, 7, 3, 4], true, sp).expect("valid shuffle"),
            vec![0, 7, 3, 4]
        );
        assert!(validate_shuffle_indices(4, &[0, 8], true, sp).is_err());
        assert!(validate_shuffle_indices(4, &[4], false, sp).is_err());
        assert!(validate_shuffle_indices(4, &[-1], true, sp).is_err());
    }
}
