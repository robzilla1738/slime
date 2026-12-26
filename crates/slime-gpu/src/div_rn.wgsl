// Binary32 division, round to nearest with ties to even. Only normal floats
// enter the estimate. All decisions about rounding use exact integer bits.
fn slime_div_rn(a: f32, b: f32) -> f32 {
    let x = bitcast<u32>(a) & 0x7fffffffu;
    let y = bitcast<u32>(b) & 0x7fffffffu;
    let sign = (bitcast<u32>(a) ^ bitcast<u32>(b)) & 0x80000000u;
    let inf = 0x7f800000u;
    if (x > inf || y > inf || (x == y && (x == 0u || x == inf))) {
        return bitcast<f32>(sign | 0x7fc00000u);
    }
    if (x == inf || y == 0u) { return bitcast<f32>(sign | inf); }
    if (x == 0u || y == inf) { return bitcast<f32>(sign); }

    // Normalize subnormals and place the significand ratio in [1, 2).
    let hidden = 0x800000u;
    let sx = select(0u, countLeadingZeros(x) - 8u, x < hidden);
    let sy = select(0u, countLeadingZeros(y) - 8u, y < hidden);
    let mx = ((x << sx) & 0x7fffffu) | hidden;
    let my = ((y << sy) & 0x7fffffu) | hidden;
    let extra = select(0u, 1u, mx < my);
    let exponent = i32(max(x >> 23u, 1u)) - i32(max(y >> 23u, 1u))
                 + 127 - i32(sx) + i32(sy) - i32(extra);
    if (exponent > 254) { return bitcast<f32>(sign | inf); }
    if (exponent < -23) { return bitcast<f32>(sign); }

    // Both factors are exactly representable. Even a several-ulp estimate
    // leaves a residual far below 2^31. The low 32 bits of the subtraction
    // therefore recover the entire signed residual of the 48-bit products.
    let numerator = mx << extra;
    // Reuse one reciprocal for the two estimates. my is a normalized
    // 24-bit integer, so its reciprocal is always normal. The exact
    // integer residual below still decides which quotient to return.
    let reciprocal = 1.0 / f32(my);
    let estimate = u32((f32(numerator) * 8388608.0) * reciprocal);
    let residual = bitcast<i32>((numerator << 23u) - estimate * my);
    // The correction is tiny (below 256). Rounding its float estimate to
    // an integer gives an error well below one, even near a half-integer.
    // Either neighbor works: the exact signed rest selects the floor below.
    let correction = i32(round(f32(residual) * reciprocal));
    let rest = residual - correction * i32(my);
    let q = u32(i32(estimate) + correction - select(0, 1, rest < 0));
    let r = u32(select(rest, rest + i32(my), rest < 0));

    // Round once, including if gradual underflow discards up to 24 bits.
    let shift = u32(max(1 - exponent, 0));
    let kept = q >> shift;
    let lost = q & ((1u << shift) - 1u);
    let halfway = 1u << shift;
    let twice = select(r * 2u, lost * 2u, shift != 0u);
    let limit = select(my, halfway, shift != 0u);
    let sticky = shift != 0u && r != 0u;
    let up = twice > limit || (twice == limit && (sticky || (kept & 1u) != 0u));
    let base = u32(max(exponent - 1, 0)) << 23u;
    return bitcast<f32>(sign | (base + kept + select(0u, 1u, up)));
}
