/* Freestanding exact IEEE-754 binary16 (f16) and bfloat16 (bf16) helpers.
 * Bit-identical counterparts to crates/slime-math/src/{f16,bf16}.rs.
 * Canonical quiet NaNs: 0x7e00 (f16), 0x7fc0 (bf16). Zero host imports. */
#include "slime_math.h"

#define SLIME_CANON_NAN_F16_BITS  ((uint16_t)0x7e00u)
#define SLIME_CANON_NAN_BF16_BITS ((uint16_t)0x7fc0u)

float __slime_cr_f16_to_f32(uint16_t bits) {
    uint32_t sign = ((uint32_t)(bits & 0x8000u)) << 16;
    uint32_t exp = (uint32_t)((bits >> 10) & 0x1fu);
    uint32_t mant = (uint32_t)(bits & 0x03ffu);
    uint32_t out;
    if (exp == 0u) {
        if (mant == 0u) {
            out = sign;
        } else {
            uint32_t lz = (uint32_t)__builtin_clz(mant) - 21u;
            uint32_t m = (mant << lz) & 0x03ffu;
            uint32_t e = (127u - 15u + 1u - lz) << 23;
            out = sign | e | (m << 13);
        }
    } else if (exp == 0x1fu) {
        out = (mant == 0u) ? (sign | 0x7f800000u) : SLIME_CANON_NAN_F32_BITS;
    } else {
        out = sign | ((exp + (127u - 15u)) << 23) | (mant << 13);
    }
    return slime_u32_to_f32(out);
}

double __slime_cr_f16_to_f64(uint16_t bits) {
    float f = __slime_cr_f16_to_f32(bits);
    return (f != f) ? slime_u64_to_f64(SLIME_CANON_NAN_F64_BITS) : (double)f;
}

uint16_t __slime_cr_f64_to_f16(double x) {
    uint64_t bits = slime_f64_to_u64(x);
    uint16_t sign = (uint16_t)((bits >> 48) & 0x8000u);
    uint64_t abs_b = bits & 0x7fffffffffffffffULL;
    if (abs_b > 0x7ff0000000000000ULL) return SLIME_CANON_NAN_F16_BITS;
    if (abs_b == 0x7ff0000000000000ULL) return (uint16_t)(sign | 0x7c00u);
    if (abs_b == 0ULL) return sign;
    int32_t exp = (int32_t)(abs_b >> 52) - 1023;
    uint64_t mant = (abs_b & 0x000fffffffffffffULL) | 0x0010000000000000ULL;
    if (exp > 15) return (uint16_t)(sign | 0x7c00u);
    if (exp >= -14) {
        const uint32_t shift = 42u;
        uint64_t base = mant >> shift;
        uint64_t rem = mant & ((1ULL << shift) - 1ULL);
        uint64_t half = 1ULL << (shift - 1u);
        uint64_t up = (rem > half || (rem == half && (base & 1ULL) != 0ULL)) ? 1ULL : 0ULL;
        uint64_t rounded = base + up;
        int32_t e_out = (rounded >= 0x800ULL) ? (exp + 1) : exp;
        uint64_t m_out = (rounded >= 0x800ULL) ? 0ULL : (rounded & 0x03ffULL);
        if (e_out > 15) return (uint16_t)(sign | 0x7c00u);
        return (uint16_t)(sign | ((uint16_t)(e_out + 15) << 10) | (uint16_t)m_out);
    }
    int32_t shift = 28 - exp;
    if (shift > 53) return sign;
    uint32_t su = (uint32_t)shift;
    uint64_t base = mant >> su;
    uint64_t rem = mant & ((1ULL << su) - 1ULL);
    uint64_t half = 1ULL << (su - 1u);
    uint64_t up = (rem > half || (rem == half && (base & 1ULL) != 0ULL)) ? 1ULL : 0ULL;
    return (uint16_t)(sign | (uint16_t)(base + up));
}

uint16_t __slime_cr_f32_to_f16(float x) {
    return (x != x) ? SLIME_CANON_NAN_F16_BITS : __slime_cr_f64_to_f16((double)x);
}

uint16_t __slime_cr_f16_add(uint16_t a, uint16_t b) { return __slime_cr_f64_to_f16(__slime_cr_f16_to_f64(a) + __slime_cr_f16_to_f64(b)); }
uint16_t __slime_cr_f16_sub(uint16_t a, uint16_t b) { return __slime_cr_f64_to_f16(__slime_cr_f16_to_f64(a) - __slime_cr_f16_to_f64(b)); }
uint16_t __slime_cr_f16_mul(uint16_t a, uint16_t b) { return __slime_cr_f64_to_f16(__slime_cr_f16_to_f64(a) * __slime_cr_f16_to_f64(b)); }
uint16_t __slime_cr_f16_div(uint16_t a, uint16_t b) { return __slime_cr_f64_to_f16(__slime_cr_f16_to_f64(a) / __slime_cr_f16_to_f64(b)); }
uint16_t __slime_cr_f16_rem(uint16_t a, uint16_t b) { return __slime_cr_f64_to_f16(__slime_cr_fmod(__slime_cr_f16_to_f64(a), __slime_cr_f16_to_f64(b))); }
uint16_t __slime_cr_f16_sqrt(uint16_t a) { return __slime_cr_f64_to_f16(__builtin_sqrt(__slime_cr_f16_to_f64(a))); }

uint16_t __slime_cr_f16_min(uint16_t a, uint16_t b) {
    int an = (a & 0x7fffu) > 0x7c00u, bn = (b & 0x7fffu) > 0x7c00u;
    if (an && bn) return SLIME_CANON_NAN_F16_BITS;
    if (an) return b;
    if (bn) return a;
    double fa = __slime_cr_f16_to_f64(a), fb = __slime_cr_f16_to_f64(b);
    return (fa == fb) ? (uint16_t)(a | b) : ((fa < fb) ? a : b);
}

uint16_t __slime_cr_f16_max(uint16_t a, uint16_t b) {
    int an = (a & 0x7fffu) > 0x7c00u, bn = (b & 0x7fffu) > 0x7c00u;
    if (an && bn) return SLIME_CANON_NAN_F16_BITS;
    if (an) return b;
    if (bn) return a;
    double fa = __slime_cr_f16_to_f64(a), fb = __slime_cr_f16_to_f64(b);
    return (fa == fb) ? (uint16_t)(a & b) : ((fa > fb) ? a : b);
}

float __slime_cr_bf16_to_f32(uint16_t bits) {
    return ((bits & 0x7fffu) > 0x7f80u)
        ? slime_u32_to_f32(SLIME_CANON_NAN_F32_BITS)
        : slime_u32_to_f32(((uint32_t)bits) << 16);
}

double __slime_cr_bf16_to_f64(uint16_t bits) {
    return ((bits & 0x7fffu) > 0x7f80u)
        ? slime_u64_to_f64(SLIME_CANON_NAN_F64_BITS)
        : (double)slime_u32_to_f32(((uint32_t)bits) << 16);
}

uint16_t __slime_cr_f32_to_bf16(float x) {
    uint32_t bits = slime_f32_to_u32(x);
    if ((bits & 0x7fffffffu) > 0x7f800000u) return SLIME_CANON_NAN_BF16_BITS;
    uint32_t lsb = (bits >> 16) & 1u;
    return (uint16_t)((bits + 0x7fffu + lsb) >> 16);
}

uint16_t __slime_cr_f64_to_bf16(double x) {
    uint64_t bits = slime_f64_to_u64(x);
    uint16_t sign = (uint16_t)((bits >> 48) & 0x8000u);
    uint64_t abs_b = bits & 0x7fffffffffffffffULL;
    if (abs_b > 0x7ff0000000000000ULL) return SLIME_CANON_NAN_BF16_BITS;
    if (abs_b == 0x7ff0000000000000ULL) return (uint16_t)(sign | 0x7f80u);
    if (abs_b == 0ULL) return sign;
    int32_t exp = (int32_t)(abs_b >> 52) - 1023;
    uint64_t mant = (abs_b & 0x000fffffffffffffULL) | 0x0010000000000000ULL;
    if (exp > 127) return (uint16_t)(sign | 0x7f80u);
    if (exp >= -126) {
        const uint32_t shift = 45u;
        uint64_t base = mant >> shift;
        uint64_t rem = mant & ((1ULL << shift) - 1ULL);
        uint64_t half = 1ULL << (shift - 1u);
        uint64_t up = (rem > half || (rem == half && (base & 1ULL) != 0ULL)) ? 1ULL : 0ULL;
        uint64_t rounded = base + up;
        int32_t e_out = (rounded >= 0x100ULL) ? (exp + 1) : exp;
        uint64_t m_out = (rounded >= 0x100ULL) ? 0ULL : (rounded & 0x7fULL);
        if (e_out > 127) return (uint16_t)(sign | 0x7f80u);
        return (uint16_t)(sign | ((uint16_t)(e_out + 127) << 7) | (uint16_t)m_out);
    }
    int32_t shift = -81 - exp;
    if (shift > 53) return sign;
    uint32_t su = (uint32_t)shift;
    uint64_t base = mant >> su;
    uint64_t rem = mant & ((1ULL << su) - 1ULL);
    uint64_t half = 1ULL << (su - 1u);
    uint64_t up = (rem > half || (rem == half && (base & 1ULL) != 0ULL)) ? 1ULL : 0ULL;
    return (uint16_t)(sign | (uint16_t)(base + up));
}

uint16_t __slime_cr_bf16_add(uint16_t a, uint16_t b) { return __slime_cr_f64_to_bf16(__slime_cr_bf16_to_f64(a) + __slime_cr_bf16_to_f64(b)); }
uint16_t __slime_cr_bf16_sub(uint16_t a, uint16_t b) { return __slime_cr_f64_to_bf16(__slime_cr_bf16_to_f64(a) - __slime_cr_bf16_to_f64(b)); }
uint16_t __slime_cr_bf16_mul(uint16_t a, uint16_t b) { return __slime_cr_f64_to_bf16(__slime_cr_bf16_to_f64(a) * __slime_cr_bf16_to_f64(b)); }
uint16_t __slime_cr_bf16_div(uint16_t a, uint16_t b) { return __slime_cr_f64_to_bf16(__slime_cr_bf16_to_f64(a) / __slime_cr_bf16_to_f64(b)); }
uint16_t __slime_cr_bf16_rem(uint16_t a, uint16_t b) { return __slime_cr_f64_to_bf16(__slime_cr_fmod(__slime_cr_bf16_to_f64(a), __slime_cr_bf16_to_f64(b))); }
uint16_t __slime_cr_bf16_sqrt(uint16_t a) { return __slime_cr_f64_to_bf16(__builtin_sqrt(__slime_cr_bf16_to_f64(a))); }

uint16_t __slime_cr_bf16_min(uint16_t a, uint16_t b) {
    int an = (a & 0x7fffu) > 0x7f80u, bn = (b & 0x7fffu) > 0x7f80u;
    if (an && bn) return SLIME_CANON_NAN_BF16_BITS;
    if (an) return b;
    if (bn) return a;
    double fa = __slime_cr_bf16_to_f64(a), fb = __slime_cr_bf16_to_f64(b);
    return (fa == fb) ? (uint16_t)(a | b) : ((fa < fb) ? a : b);
}

uint16_t __slime_cr_bf16_max(uint16_t a, uint16_t b) {
    int an = (a & 0x7fffu) > 0x7f80u, bn = (b & 0x7fffu) > 0x7f80u;
    if (an && bn) return SLIME_CANON_NAN_BF16_BITS;
    if (an) return b;
    if (bn) return a;
    double fa = __slime_cr_bf16_to_f64(a), fb = __slime_cr_bf16_to_f64(b);
    return (fa == fb) ? (uint16_t)(a & b) : ((fa > fb) ? a : b);
}
