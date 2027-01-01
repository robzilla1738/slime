//! Rust float casts truncate finite values towards zero, saturate at the
//! destination bounds, and map NaN to zero. Slime's native truncation traps
//! on overflow. Convert the magnitude at full width before narrowing it.
use super::Emitter;

#[derive(Default)]
pub(crate) struct FloatCasts {
    signed: bool,
    unsigned: bool,
}

impl Emitter {
    pub(super) fn float_cast(&mut self, expr: &str, source: &str, target: &str) -> String {
        let (method, wide) = if target.starts_with('i') {
            self.float_casts.signed = true;
            ("signed", "i128")
        } else {
            self.float_casts.unsigned = true;
            ("unsigned", "u128")
        };
        let widen = if source == "f32" { ".to_f64()" } else { "" };
        let mut call = format!("{}_{method}({expr}{widen})", self.cast_prefix);
        if target != wide {
            call.push_str(&format!(".saturating_to_{target}()"));
        }
        call
    }

    pub(crate) fn emit_float_helpers(&mut self) {
        let used = std::mem::take(&mut self.float_casts);
        if !(used.signed || used.unsigned) {
            return;
        }
        let prefix = &self.cast_prefix;
        self.out.push_str(&format!(
            r#"
// Truncate the significand once before narrowing to the destination width.
@no_alloc
fn {prefix}_magnitude(v: f64) -> u128 {{
    let bits = v.to_bits()
    let exponent = ((bits >> 52u32) & 2047u64).to_u32()
    let fraction = bits & 0x000fffffffffffffu64
    if exponent < 1023u32 || (exponent == 2047u32 && fraction != 0u64) {{ return 0u128 }}
    if exponent >= 1151u32 {{ return ~0u128 }}
    let significand = (fraction | 0x0010000000000000u64).to_u128()
    if exponent >= 1075u32 {{
        significand << (exponent - 1075u32)
    }} else {{
        significand >> (1075u32 - exponent)
    }}
}}
"#
        ));
        if used.signed {
            self.out.push_str(&format!(
                r#"
@no_alloc
fn {prefix}_signed(v: f64) -> i128 {{
    let mag = {prefix}_magnitude(v)
    if v < 0.0f64 {{
        if mag >= (1u128 << 127u32) {{ return (1u128 << 127u32).wrapping_to_i128() }}
        return -mag.to_i128()
    }}
    mag.saturating_to_i128()
}}
"#
            ));
        }
        if used.unsigned {
            self.out.push_str(&format!(
                r#"
@no_alloc
fn {prefix}_unsigned(v: f64) -> u128 {{
    if v < 0.0f64 {{ return 0u128 }}
    {prefix}_magnitude(v)
}}
"#
            ));
        }
    }
}
