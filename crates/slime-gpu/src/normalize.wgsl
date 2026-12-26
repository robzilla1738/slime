// Specialize WIDTH to the vector width at import. Match VecNormalize even
// when the GPU flushes subnormal squared lengths to zero.
fn slime_normalizeWIDTH(x: vecWIDTHf) -> vecWIDTHf {
    let len = length(x);
    // For length >= 2^-50, up to three flushed squares together contribute
    // less than half an ulp of the squared length. Below that threshold a
    // normal length can still hide a significant subnormal square.
    if (len >= 0x1p-50f) { return x / len; }

    // Count each square in units of the smallest binary32 subnormal. Scale
    // before multiplying so no meaningful intermediate is subnormal.
    let scaled = x * 0x1p+74f;
    let squares = (scaled * 2.0) * scaled;
    let whole = floor(squares);
    let fraction = squares - whole;

    // A rounded product can land on 0.5 when the exact product was slightly
    // above or below. Half steps for subnormal squares are multiples of
    // 2^24 in the 48-bit significand product. Its low 24 bits therefore
    // encode the signed residual (strictly smaller than 2^23 in magnitude,
    // since a square cannot have exactly 23 trailing zero bits).
    let m = (bitcast<vecWIDTHu>(x) & vecWIDTHu(0x7fffffu)) | vecWIDTHu(0x800000u);
    let low = (m * m) & vecWIDTHu(0xffffffu);
    // Exact half steps round down: odd squares are 1 modulo 4, so the
    // integer part of an exact half-integer square in these units is even.
    let above = (low > vecWIDTHu(0u)) & (low < vecWIDTHu(0x800000u));
    let up = (fraction > vecWIDTHf(0.5)) | ((fraction == vecWIDTHf(0.5)) & above);
    let units = whole + select(vecWIDTHf(0.0), vecWIDTHf(1.0), up);
    let sum = dot(units, vecWIDTHf(0.5));
    if (sum == 0.0) { return vecWIDTHf(0.0); }
    return scaled / sqrt(sum);
}
