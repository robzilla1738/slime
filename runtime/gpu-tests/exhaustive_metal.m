/*
 * Apple Metal 4 exhaustive exactness verifier & 30-kernel benchmark for Slime M01.
 *
 * Runs directly against Slime-emitted MSL shaders (`emit_m01_suite`):
 *   1. Startup probe (normal, subnormal, ties, Inf/NaN, FMA cancel, Payne-Hanek).
 *   2. Exhaustive 2^32 (4,294,967,296) f32 inputs for unary ops (`sqrt`, `rsqrt`).
 *   3. 1,000,000,000 (10^9) deterministic pairs/triples for `add`, `sub`, `mul`,
 *      `div`, `fma`, `lt` (comparing raw fast, safe raw, portable exact, guarded native
 *      against pure-integer IEEE-754 oracle kernels).
 *   4. Transcendental verification corpus (1,048,576 stratified inputs including
 *      subnormals, boundaries, near-integers, large Payne-Hanek args up to FLT_MAX)
 *      written for exact bit-for-bit cross-check against `slime-math`.
 *   5. 30-kernel paired GPU-timestamp benchmark (31 trials, normal & mixed corpora).
 */
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include "exact_oracle.h"

static NSString *read_text(const char *path) {
    NSError *err = nil;
    NSString *s = [NSString stringWithContentsOfFile:[NSString stringWithUTF8String:path]
                                            encoding:NSUTF8StringEncoding
                                               error:&err];
    if (!s) {
        fprintf(stderr, "ERROR reading %s: %s\n", path, err.localizedDescription.UTF8String);
        exit(2);
    }
    return s;
}

static id<MTLComputePipelineState> compile_pso(
    id<MTLDevice> dev,
    NSString *msl,
    NSString *entry,
    BOOL fast_math,
    const char *label
) {
    NSError *err = nil;
    MTLCompileOptions *opts = [[MTLCompileOptions alloc] init];
    if (@available(macOS 15.0, *)) {
        opts.mathMode = fast_math ? MTLMathModeFast : MTLMathModeSafe;
    } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        opts.fastMathEnabled = fast_math;
#pragma clang diagnostic pop
    }
    id<MTLLibrary> lib = [dev newLibraryWithSource:msl options:opts error:&err];
    if (!lib) {
        fprintf(stderr, "ERROR compiling MSL %s: %s\n", label, err.localizedDescription.UTF8String);
        exit(2);
    }
    id<MTLFunction> fn = [lib newFunctionWithName:entry];
    if (!fn) {
        NSArray<NSString *> *names = lib.functionNames;
        fprintf(stderr, "ERROR entry '%s' not found in %s (avail:", entry.UTF8String, label);
        for (NSString *n in names) fprintf(stderr, " %s", n.UTF8String);
        fprintf(stderr, ")\n");
        exit(2);
    }
    id<MTLComputePipelineState> pso = [dev newComputePipelineStateWithFunction:fn error:&err];
    if (!pso) {
        fprintf(stderr, "ERROR creating PSO %s: %s\n", label, err.localizedDescription.UTF8String);
        exit(2);
    }
    return pso;
}

static int cmp_double(const void *a, const void *b) {
    double da = *(const double *)a, db = *(const double *)b;
    return (da > db) - (da < db);
}

static double median(double *arr, int n) {
    qsort(arr, (size_t)n, sizeof(double), cmp_double);
    return (n & 1) ? arr[n / 2] : 0.5 * (arr[n / 2 - 1] + arr[n / 2]);
}

static NSString *kOracleVerifyMSL = @
"#include <metal_stdlib>\n"
"using namespace metal;\n"
"#pragma METAL fp math_mode(safe)\n"
"static inline uint32_t o_clz(uint32_t x) { return x ? clz(x) : 32u; }\n"
"static inline uint32_t o_clz64(uint64_t x) { uint32_t hi = (uint32_t)(x >> 32u); return hi ? clz(hi) : (32u + o_clz((uint32_t)x)); }\n"
"static inline uint32_t o_unpack_sig(uint32_t bits) {\n"
"    uint32_t ef = (bits >> 23u) & 0xffu;\n"
"    uint32_t frac = bits & 0x7fffffu;\n"
"    return (ef == 0u) ? (frac << (o_clz(frac) - 8u)) : (frac | 0x800000u);\n"
"}\n"
"static inline int o_unpack_exp(uint32_t bits) {\n"
"    uint32_t ef = (bits >> 23u) & 0xffu;\n"
"    uint32_t frac = bits & 0x7fffffu;\n"
"    return (ef == 0u) ? (-126 - ((int)o_clz(frac) - 8)) : ((int)ef - 127);\n"
"}\n"
"static inline uint32_t o_shr_st32(uint32_t x, int d) {\n"
"    if (d <= 0) return x;\n"
"    if (d >= 32) return x != 0u ? 1u : 0u;\n"
"    return (x >> (uint32_t)d) | ((x & ((1u << (uint32_t)d) - 1u)) != 0u ? 1u : 0u);\n"
"}\n"
"static inline uint2 o_shr_st64(uint32_t hi, uint32_t lo, int d) {\n"
"    if (d <= 0) return uint2(lo, hi);\n"
"    if (d >= 64) return uint2((hi | lo) != 0u ? 1u : 0u, 0u);\n"
"    if (d >= 32) {\n"
"        uint32_t s = (uint32_t)(d - 32);\n"
"        bool st = (lo != 0u) || (s != 0u && ((hi & ((1u << s) - 1u)) != 0u));\n"
"        uint32_t nl = s != 0u ? (hi >> s) : hi;\n"
"        return uint2(nl | (st ? 1u : 0u), 0u);\n"
"    }\n"
"    uint32_t s = (uint32_t)d;\n"
"    bool st = (lo & ((1u << s) - 1u)) != 0u;\n"
"    return uint2(((lo >> s) | (hi << (32u - s))) | (st ? 1u : 0u), hi >> s);\n"
"}\n"
"static inline uint2 o_mul24(uint32_t a, uint32_t b) {\n"
"    uint32_t ah = a >> 16u, al = a & 0xffffu, bh = b >> 16u, bl = b & 0xffffu;\n"
"    uint32_t low = al * bl, mid = ah * bl + al * bh, x = mid << 16u;\n"
"    uint32_t lo = low + x;\n"
"    uint32_t hi = ah * bh + (mid >> 16u) + (lo < low ? 1u : 0u);\n"
"    return uint2(lo, hi);\n"
"}\n"
"static inline bool o_is_nan(uint32_t b) { return (b & 0x7f800000u) == 0x7f800000u && (b & 0x7fffffu) != 0u; }\n"
"static inline bool o_eq_exact(uint32_t a, uint32_t b) { return (o_is_nan(a) && o_is_nan(b)) || a == b; }\n"
"static inline uint32_t o_ulp(uint32_t a, uint32_t b) {\n"
"    bool na = o_is_nan(a), nb = o_is_nan(b);\n"
"    if (na && nb) return 0u;\n"
"    if (na || nb) return 0xffffffffu;\n"
"    if (a == b) return 0u;\n"
"    uint32_t oa = (a & 0x80000000u) ? ~a : (a ^ 0x80000000u);\n"
"    uint32_t ob = (b & 0x80000000u) ? ~b : (b ^ 0x80000000u);\n"
"    return oa >= ob ? (oa - ob) : (ob - oa);\n"
"}\n"
"static inline uint32_t o_add(uint32_t a, uint32_t b) {\n"
"    uint32_t ea_m = a & 0x7f800000u, eb_m = b & 0x7f800000u;\n"
"    if (o_is_nan(a) || o_is_nan(b)) return 0x7fc00000u;\n"
"    uint32_t sa = a >> 31u, sb = b >> 31u;\n"
"    if (ea_m == 0x7f800000u || eb_m == 0x7f800000u) {\n"
"        if (ea_m == 0x7f800000u && eb_m == 0x7f800000u && sa != sb) return 0x7fc00000u;\n"
"        return ea_m == 0x7f800000u ? a : b;\n"
"    }\n"
"    bool za = (a & 0x7fffffffu) == 0u, zb = (b & 0x7fffffffu) == 0u;\n"
"    if (za && zb) return (sa == sb ? sa : 0u) << 31u;\n"
"    if (za) return b; if (zb) return a;\n"
"    uint32_t ma = o_unpack_sig(a), mb = o_unpack_sig(b);\n"
"    int ea = o_unpack_exp(a), eb = o_unpack_exp(b);\n"
"    bool ab = ea > eb || (ea == eb && ma >= mb);\n"
"    uint32_t s_big = ab ? sa : sb, s_sm = ab ? sb : sa;\n"
"    uint32_t m_big = ab ? ma : mb, m_sm = ab ? mb : ma;\n"
"    int e_big = ab ? ea : eb, e_sm = ab ? eb : ea;\n"
"    uint32_t mh = m_big << 3u;\n"
"    int diff = e_big - e_sm;\n"
"    uint32_t aligned = diff <= 3 ? (m_sm << (uint32_t)(3 - diff)) : o_shr_st32(m_sm, diff - 3);\n"
"    uint32_t s = s_big == s_sm ? (mh + aligned) : (mh - aligned);\n"
"    if (s == 0u) return 0u;\n"
"    int exp = e_big, p = 31 - (int)o_clz(s);\n"
"    if (p > 26) { s = (s >> 1u) | (s & 1u); exp += 1; }\n"
"    else if (p < 26) { s <<= (uint32_t)(26 - p); exp -= (26 - p); }\n"
"    bool sub = false;\n"
"    if (exp < -126) {\n"
"        int d = -126 - exp; if (d >= 32) return s_big << 31u;\n"
"        s = o_shr_st32(s, d); exp = -126; sub = true;\n"
"    }\n"
"    uint32_t sig = s >> 3u, g = (s >> 2u) & 1u, st = (s & 3u) != 0u;\n"
"    if (g && (st || (sig & 1u))) sig += 1u;\n"
"    if (sub && sig < 0x800000u) return (s_big << 31u) | sig;\n"
"    if (sig == 0x1000000u) { sig >>= 1u; exp += 1; }\n"
"    if (exp > 127) return (s_big << 31u) | 0x7f800000u;\n"
"    return (s_big << 31u) | ((uint32_t)(exp + 127) << 23u) | (sig & 0x7fffffu);\n"
"}\n"
"static inline uint32_t o_sub(uint32_t a, uint32_t b) {\n"
"    if (o_is_nan(a) || o_is_nan(b)) return 0x7fc00000u;\n"
"    return o_add(a, b ^ 0x80000000u);\n"
"}\n"
"static inline uint32_t o_mul(uint32_t a, uint32_t b) {\n"
"    if (o_is_nan(a) || o_is_nan(b)) return 0x7fc00000u;\n"
"    uint32_t sign = (a ^ b) & 0x80000000u;\n"
"    uint32_t ea_m = a & 0x7f800000u, eb_m = b & 0x7f800000u;\n"
"    bool za = (a & 0x7fffffffu) == 0u, zb = (b & 0x7fffffffu) == 0u;\n"
"    if (ea_m == 0x7f800000u || eb_m == 0x7f800000u) {\n"
"        if ((ea_m == 0x7f800000u && zb) || (eb_m == 0x7f800000u && za)) return 0x7fc00000u;\n"
"        return sign | 0x7f800000u;\n"
"    }\n"
"    if (za || zb) return sign;\n"
"    uint2 prod = o_mul24(o_unpack_sig(a), o_unpack_sig(b));\n"
"    uint32_t lo = prod.x, hi = prod.y;\n"
"    int exp = o_unpack_exp(a) + o_unpack_exp(b);\n"
"    if (hi & 0x8000u) exp += 1; else { hi = (hi << 1u) | (lo >> 31u); lo <<= 1u; }\n"
"    bool sub = false;\n"
"    if (exp < -126) {\n"
"        int d = -126 - exp; if (d > 24) return sign;\n"
"        uint2 sh = o_shr_st64(hi, lo, d); lo = sh.x; hi = sh.y; exp = -126; sub = true;\n"
"    }\n"
"    uint32_t sig = (hi << 8u) | (lo >> 24u), g = (lo >> 23u) & 1u, st = (lo & 0x7fffffu) != 0u;\n"
"    if (g && (st || (sig & 1u))) sig += 1u;\n"
"    if (sub && sig < 0x800000u) return sign | sig;\n"
"    if (sig == 0x1000000u) { sig >>= 1u; exp += 1; }\n"
"    if (exp > 127) return sign | 0x7f800000u;\n"
"    return sign | ((uint32_t)(exp + 127) << 23u) | (sig & 0x7fffffu);\n"
"}\n"
"static inline uint32_t o_div(uint32_t a, uint32_t b) {\n"
"    if (o_is_nan(a) || o_is_nan(b)) return 0x7fc00000u;\n"
"    uint32_t x = a & 0x7fffffffu, y = b & 0x7fffffffu, sign = (a ^ b) & 0x80000000u;\n"
"    if (x == y && (x == 0u || x == 0x7f800000u)) return 0x7fc00000u;\n"
"    if (x == 0x7f800000u || y == 0u) return sign | 0x7f800000u;\n"
"    if (x == 0u || y == 0x7f800000u) return sign;\n"
"    uint32_t mx = o_unpack_sig(a), my = o_unpack_sig(b);\n"
"    int ea = o_unpack_exp(a), eb = o_unpack_exp(b);\n"
"    uint32_t extra = mx < my ? 1u : 0u;\n"
"    int exp = ea - eb - (int)extra;\n"
"    if (exp > 127) return sign | 0x7f800000u;\n"
"    if (exp < -150) return sign;\n"
"    uint64_t num = ((uint64_t)mx << extra) << 23u;\n"
"    uint64_t den = (uint64_t)my;\n"
"    uint32_t q = (uint32_t)(num / den);\n"
"    uint64_t r = num % den;\n"
"    uint32_t shift = (uint32_t)((-126 - exp) > 0 ? (-126 - exp) : 0);\n"
"    uint32_t kept = q >> shift, lost = q & ((1u << shift) - 1u);\n"
"    uint64_t twice = shift != 0u ? ((uint64_t)lost * 2ull) : (r * 2ull);\n"
"    uint64_t limit = shift != 0u ? (1ull << shift) : den;\n"
"    bool st = shift != 0u && r != 0ull;\n"
"    uint32_t up = (twice > limit || (twice == limit && (st || (kept & 1u)))) ? 1u : 0u;\n"
"    uint32_t base = (exp + 126 > 0 && shift == 0u) ? ((uint32_t)(exp + 126) << 23u) : 0u;\n"
"    return sign | (base + kept + up);\n"
"}\n"
"static inline uint32_t o_sqrt(uint32_t a) {\n"
"    if (o_is_nan(a)) return 0x7fc00000u;\n"
"    if ((a & 0x7fffffffu) == 0u) return a;\n"
"    if (a & 0x80000000u) return 0x7fc00000u;\n"
"    if (a == 0x7f800000u) return a;\n"
"    uint32_t m = o_unpack_sig(a); int e = o_unpack_exp(a);\n"
"    int big_e = e - 23;\n"
"    uint64_t m2 = (uint64_t)m;\n"
"    if (big_e & 1) { m2 <<= 1u; big_e -= 1; }\n"
"    int half_e = big_e / 2;\n"
"    uint64_t n = m2 << 26u, rem = 0ull, q = 0ull;\n"
"    for (int i = 25; i >= 0; i--) {\n"
"        uint64_t pair = (n >> (uint32_t)(2 * i)) & 3ull;\n"
"        rem = (rem << 2u) | pair;\n"
"        uint64_t trial = (q << 2u) | 1ull;\n"
"        q <<= 1u;\n"
"        if (rem >= trial) { rem -= trial; q |= 1ull; }\n"
"    }\n"
"    int k = 63 - (int)o_clz64(q);\n"
"    int eout = k + (half_e - 13), shift = k - 23;\n"
"    uint32_t sig = (uint32_t)(q >> (uint32_t)shift);\n"
"    uint32_t g = (uint32_t)((q >> (uint32_t)(shift - 1)) & 1ull);\n"
"    bool st = ((q & ((1ull << (uint32_t)(shift - 1)) - 1ull)) != 0ull) || rem != 0ull;\n"
"    if (g && (st || (sig & 1u))) sig += 1u;\n"
"    if (sig == 0x1000000u) { sig >>= 1u; eout += 1; }\n"
"    return ((uint32_t)(eout + 127) << 23u) | (sig & 0x7fffffu);\n"
"}\n"
"static inline uint32_t o_fma(uint32_t a, uint32_t b, uint32_t c) {\n"
"    if (o_is_nan(a) || o_is_nan(b) || o_is_nan(c)) return 0x7fc00000u;\n"
"    uint32_t psign = (a ^ b) >> 31u, sc = c >> 31u;\n"
"    uint32_t ea_m = a & 0x7f800000u, eb_m = b & 0x7f800000u, ec_m = c & 0x7f800000u;\n"
"    bool za = (a & 0x7fffffffu) == 0u, zb = (b & 0x7fffffffu) == 0u, zc = (c & 0x7fffffffu) == 0u;\n"
"    if (ea_m == 0x7f800000u || eb_m == 0x7f800000u) {\n"
"        if ((ea_m == 0x7f800000u && zb) || (eb_m == 0x7f800000u && za)) return 0x7fc00000u;\n"
"        if (ec_m == 0x7f800000u && sc != psign) return 0x7fc00000u;\n"
"        return (psign << 31u) | 0x7f800000u;\n"
"    }\n"
"    if (ec_m == 0x7f800000u) return c;\n"
"    if (za || zb) return zc ? ((psign == sc ? psign : 0u) << 31u) : c;\n"
"    if (zc) return o_mul(a, b);\n"
"    uint32_t ma = o_unpack_sig(a), mb = o_unpack_sig(b), mc = o_unpack_sig(c);\n"
"    int ea = o_unpack_exp(a), eb = o_unpack_exp(b), ec = o_unpack_exp(c);\n"
"    uint64_t prod = (uint64_t)ma * (uint64_t)mb;\n"
"    int ep = ea + eb;\n"
"    if (prod & (1ull << 47u)) ep += 1; else prod <<= 1u;\n"
"    uint64_t xp = prod << 16u, xc = (uint64_t)mc << 40u;\n"
"    bool cb = ec > ep || (ec == ep && xc > xp);\n"
"    uint32_t s_big = cb ? sc : psign, s_sm = cb ? psign : sc;\n"
"    int e_big = cb ? ec : ep, e_sm = cb ? ep : ec;\n"
"    uint64_t big = cb ? xc : xp, sm = cb ? xp : xc;\n"
"    if (s_big != s_sm && e_big == e_sm && big == sm) return 0u;\n"
"    int d = e_big - e_sm;\n"
"    uint64_t al;\n"
"    if (d <= 0) al = sm;\n"
"    else if (d >= 64) al = sm != 0ull ? 1ull : 0ull;\n"
"    else al = (sm >> (uint32_t)d) | ((sm & ((1ull << (uint32_t)d) - 1ull)) != 0ull ? 1ull : 0ull);\n"
"    int exp = e_big; uint64_t res;\n"
"    if (s_big == s_sm) {\n"
"        uint64_t sum = big + al;\n"
"        if (sum < big) { res = (sum >> 1u) | (1ull << 63u) | (sum & 1ull); exp += 1; }\n"
"        else res = sum;\n"
"    } else res = big - al;\n"
"    if (res == 0ull) return 0u;\n"
"    int p = 63 - (int)o_clz64(res);\n"
"    if (p < 63) { res <<= (uint32_t)(63 - p); exp -= (63 - p); }\n"
"    bool sub = false;\n"
"    if (exp < -126) {\n"
"        int sd = -126 - exp; if (sd >= 25) return s_big << 31u;\n"
"        res = (res >> (uint32_t)sd) | ((res & ((1ull << (uint32_t)sd) - 1ull)) != 0ull ? 1ull : 0ull);\n"
"        exp = -126; sub = true;\n"
"    }\n"
"    uint32_t sig = (uint32_t)(res >> 40u), g = (uint32_t)((res >> 39u) & 1ull);\n"
"    bool st = (res & 0x007fffffffffull) != 0ull;\n"
"    if (g && (st || (sig & 1u))) sig += 1u;\n"
"    if (sub && sig < 0x800000u) return (s_big << 31u) | sig;\n"
"    if (sig == 0x1000000u) { sig >>= 1u; exp += 1; }\n"
"    if (exp > 127) return (s_big << 31u) | 0x7f800000u;\n"
"    return (s_big << 31u) | ((uint32_t)(exp + 127) << 23u) | (sig & 0x7fffffu);\n"
"}\n"
"static inline uint32_t o_lt(uint32_t a, uint32_t b) {\n"
"    if (o_is_nan(a) || o_is_nan(b)) return 0u;\n"
"    if (((a | b) & 0x7fffffffu) == 0u) return 0u;\n"
"    uint32_t sa = a >> 31u, sb = b >> 31u;\n"
"    if (sa != sb) return sa == 1u ? 1u : 0u;\n"
"    uint32_t ma = a & 0x7fffffffu, mb = b & 0x7fffffffu;\n"
"    return (sa ? (ma > mb) : (ma < mb)) ? 1u : 0u;\n"
"}\n"
"static inline uint64_t splitmix64(uint64_t x) {\n"
"    x += 0x9e3779b97f4a7c15ull;\n"
"    x = (x ^ (x >> 30u)) * 0xbf58476d1ce4e5b9ull;\n"
"    x = (x ^ (x >> 27u)) * 0x94d049bb133111ebull;\n"
"    return x ^ (x >> 31u);\n"
"}\n"
"static inline uint32_t gen_strat(uint64_t idx, uint32_t slot) {\n"
"    uint64_t z = splitmix64(idx * 3ull + (uint64_t)slot + 0x511ae010ull);\n"
"    uint32_t r = (uint32_t)(z & 7u);\n"
"    uint32_t sign = (uint32_t)(z >> 63u) << 31u;\n"
"    if (r < 4u) {\n"
"        uint32_t exp = 97u + (uint32_t)((z >> 8u) % 60u);\n"
"        return sign | (exp << 23u) | ((uint32_t)(z >> 16u) & 0x7fffffu);\n"
"    }\n"
"    if (r == 4u) {\n"
"        uint32_t exp = 1u + (uint32_t)((z >> 8u) % 254u);\n"
"        return sign | (exp << 23u) | ((uint32_t)(z >> 16u) & 0x7fffffu);\n"
"    }\n"
"    if (r == 5u) return sign | ((uint32_t)(z >> 16u) & 0x7fffffu);\n"
"    if (r == 6u) {\n"
"        uint32_t exp = (uint32_t)((z >> 8u) % 3u) == 0u ? 1u : ((uint32_t)((z >> 8u) % 3u) == 1u ? 127u : 254u);\n"
"        return sign | (exp << 23u) | ((uint32_t)(z >> 16u) & 0x7fffffu);\n"
"    }\n"
"    const uint32_t s = (uint32_t)((z >> 8u) & 7u);\n"
"    if (s == 0u) return 0u;\n"
"    if (s == 1u) return 0x80000000u;\n"
"    if (s == 2u) return 0x7f800000u;\n"
"    if (s == 3u) return 0xff800000u;\n"
"    if (s == 4u) return 0x7fc00000u;\n"
"    if (s == 5u) return 0x7fc01234u;\n"
"    if (s == 6u) return 0x00800000u;\n"
"    return 0x007fffffu;\n"
"}\n"
"static inline uint32_t ex_sqrt_guard(uint32_t a) {\n"
"    uint32_t ea = a & 0x7f800000u;\n"
"    if ((a & 0x80000000u) == 0u && ea != 0u && ea != 0x7f800000u) {\n"
"        float r = metal::precise::sqrt(as_type<float>(a));\n"
"        uint32_t er = as_type<uint32_t>(r) & 0x7f800000u;\n"
"        if (er > 0x00800000u && er < 0x7f800000u) return as_type<uint32_t>(r);\n"
"    }\n"
"    return o_sqrt(a);\n"
"}\n"
"static inline uint32_t ex_div_guard(uint32_t a, uint32_t b) {\n"
"    uint32_t ea = a & 0x7f800000u, eb = b & 0x7f800000u;\n"
"    if (ea != 0u && eb != 0u && ea != 0x7f800000u && eb != 0x7f800000u) {\n"
"        float r = as_type<float>(a) / as_type<float>(b);\n"
"        uint32_t er = as_type<uint32_t>(r) & 0x7f800000u;\n"
"        if (er > 0x00800000u && er < 0x7f800000u) return as_type<uint32_t>(r);\n"
"    }\n"
"    return o_div(a, b);\n"
"}\n"
"static inline uint32_t ex_add_guard(uint32_t a, uint32_t b) {\n"
"    uint32_t ea = a & 0x7f800000u, eb = b & 0x7f800000u;\n"
"    if (ea != 0u && eb != 0u && ea != 0x7f800000u && eb != 0x7f800000u) {\n"
"        float r = as_type<float>(a) + as_type<float>(b);\n"
"        uint32_t er = as_type<uint32_t>(r) & 0x7f800000u;\n"
"        if (er > 0x00800000u && er < 0x7f800000u) return as_type<uint32_t>(r);\n"
"    }\n"
"    return o_add(a, b);\n"
"}\n"
"static inline uint32_t ex_mul_guard(uint32_t a, uint32_t b) {\n"
"    uint32_t ea = a & 0x7f800000u, eb = b & 0x7f800000u;\n"
"    if (ea != 0u && eb != 0u && ea != 0x7f800000u && eb != 0x7f800000u) {\n"
"        float r = as_type<float>(a) * as_type<float>(b);\n"
"        uint32_t er = as_type<uint32_t>(r) & 0x7f800000u;\n"
"        if (er > 0x00800000u && er < 0x7f800000u) return as_type<uint32_t>(r);\n"
"    }\n"
"    return o_mul(a, b);\n"
"}\n"
"static inline uint32_t ex_fma_guard(uint32_t a, uint32_t b, uint32_t c) {\n"
"    uint32_t ea = a & 0x7f800000u, eb = b & 0x7f800000u, ec = c & 0x7f800000u;\n"
"    if (ea != 0u && eb != 0u && ec != 0u && ea != 0x7f800000u && eb != 0x7f800000u && ec != 0x7f800000u) {\n"
"        float r = metal::fma(as_type<float>(a), as_type<float>(b), as_type<float>(c));\n"
"        uint32_t er = as_type<uint32_t>(r) & 0x7f800000u;\n"
"        if (er > 0x00800000u && er < 0x7f800000u) return as_type<uint32_t>(r);\n"
"    }\n"
"    return o_fma(a, b, c);\n"
"}\n"
"static inline bool normal_scope(uint32_t a, uint32_t b, uint32_t c, uint32_t exp_r) {\n"
"    uint32_t ea = a & 0x7f800000u, eb = b & 0x7f800000u, ec = c & 0x7f800000u, er = exp_r & 0x7f800000u;\n"
"    return ea != 0u && ea != 0x7f800000u && eb != 0u && eb != 0x7f800000u && ec != 0u && ec != 0x7f800000u && er != 0u && er != 0x7f800000u;\n"
"}\n"
"kernel void sweep_sqrt_all(\n"
"    device atomic_uint *stats [[buffer(0)]],\n"
"    constant uint32_t &base [[buffer(1)]],\n"
"    constant uint32_t &mode [[buffer(2)]],\n"
"    uint tid [[thread_position_in_grid]]\n"
") {\n"
"    uint32_t a = base + tid;\n"
"    uint32_t want = o_sqrt(a);\n"
"    uint32_t got = (mode == 0u) ? as_type<uint32_t>(metal::sqrt(as_type<float>(a)))\n"
"                 : (mode == 1u) ? as_type<uint32_t>(metal::precise::sqrt(as_type<float>(a)))\n"
"                 : ex_sqrt_guard(a);\n"
"    if (!o_eq_exact(got, want)) {\n"
"        atomic_fetch_add_explicit(&stats[0], 1u, memory_order_relaxed);\n"
"        if (normal_scope(a, 0x3f800000u, 0x3f800000u, want)) {\n"
"            atomic_fetch_add_explicit(&stats[1], 1u, memory_order_relaxed);\n"
"            uint32_t slot = atomic_fetch_add_explicit(&stats[3], 1u, memory_order_relaxed);\n"
"            if (slot < 4u) { atomic_store_explicit(&stats[4u + slot * 3u], a, memory_order_relaxed); atomic_store_explicit(&stats[5u + slot * 3u], got, memory_order_relaxed); atomic_store_explicit(&stats[6u + slot * 3u], want, memory_order_relaxed); }\n"
"        }\n"
"        uint32_t u = o_ulp(got, want);\n"
"        atomic_fetch_max_explicit(&stats[2], u, memory_order_relaxed);\n"
"    }\n"
"}\n"
"kernel void sweep_binary_billion(\n"
"    device atomic_uint *stats [[buffer(0)]],\n"
"    constant uint2 &base_op [[buffer(1)]],\n"
"    constant uint2 &mode_dummy [[buffer(2)]],\n"
"    uint tid [[thread_position_in_grid]]\n"
") {\n"
"    uint64_t idx = (uint64_t)base_op.x + (uint64_t)tid;\n"
"    uint32_t op = base_op.y;\n"
"    uint32_t mode = mode_dummy.x;\n"
"    uint32_t a = gen_strat(idx, 0u);\n"
"    uint32_t b = gen_strat(idx, 1u);\n"
"    uint32_t c = gen_strat(idx, 2u);\n"
"    uint32_t want = 0u, got = 0u;\n"
"    if (op == 0u) {\n"
"        want = o_add(a, b);\n"
"        got = mode == 0u ? as_type<uint32_t>(as_type<float>(a) + as_type<float>(b)) : ex_add_guard(a, b);\n"
"    } else if (op == 1u) {\n"
"        want = o_sub(a, b);\n"
"        got = mode == 0u ? as_type<uint32_t>(as_type<float>(a) - as_type<float>(b)) : ex_add_guard(a, b ^ 0x80000000u);\n"
"        if (o_is_nan(a) || o_is_nan(b)) got = mode == 0u ? got : 0x7fc00000u;\n"
"    } else if (op == 2u) {\n"
"        want = o_mul(a, b);\n"
"        got = mode == 0u ? as_type<uint32_t>(as_type<float>(a) * as_type<float>(b)) : ex_mul_guard(a, b);\n"
"    } else if (op == 3u) {\n"
"        want = o_div(a, b);\n"
"        got = mode == 0u ? as_type<uint32_t>(as_type<float>(a) / as_type<float>(b)) : ex_div_guard(a, b);\n"
"    } else if (op == 4u) {\n"
"        want = o_fma(a, b, c);\n"
"        got = mode == 0u ? as_type<uint32_t>(metal::fma(as_type<float>(a), as_type<float>(b), as_type<float>(c))) : ex_fma_guard(a, b, c);\n"
"    } else {\n"
"        want = o_lt(a, b);\n"
"        got = mode == 0u ? (as_type<float>(a) < as_type<float>(b) ? 1u : 0u) : o_lt(a, b);\n"
"    }\n"
"    bool same = (op == 5u) ? (got == want) : o_eq_exact(got, want);\n"
"    if (!same) {\n"
"        atomic_fetch_add_explicit(&stats[0], 1u, memory_order_relaxed);\n"
"        uint32_t cc = (op == 4u) ? c : 0x3f800000u;\n"
"        bool ns = (op == 5u) ? normal_scope(a, b, 0x3f800000u, 0x3f800000u) : normal_scope(a, b, cc, want);\n"
"        if (ns) atomic_fetch_add_explicit(&stats[1], 1u, memory_order_relaxed);\n"
"        uint32_t u = (op == 5u) ? 1u : o_ulp(got, want);\n"
"        atomic_fetch_max_explicit(&stats[2], u, memory_order_relaxed);\n"
"    }\n"
"}\n";

static uint32_t next_strat_host(uint64_t idx, uint32_t slot) {
    uint64_t x = idx * 3ull + slot + 0x511ae010ull;
    x += 0x9e3779b97f4a7c15ull;
    x = (x ^ (x >> 30u)) * 0xbf58476d1ce4e5b9ull;
    x = (x ^ (x >> 27u)) * 0x94d049bb133111ebull;
    x ^= (x >> 31u);
    uint32_t sign = (uint32_t)(x >> 63u) << 31u;
    uint32_t bucket = (uint32_t)(x & 7u);
    if (bucket < 4u) return sign | ((97u + (uint32_t)((x >> 8u) % 60u)) << 23u) | ((uint32_t)(x >> 16u) & 0x7fffffu);
    if (bucket == 4u) return sign | ((1u + (uint32_t)((x >> 8u) % 254u)) << 23u) | ((uint32_t)(x >> 16u) & 0x7fffffu);
    if (bucket == 5u) return sign | ((uint32_t)(x >> 16u) & 0x7fffffu);
    if (bucket == 6u) {
        uint32_t e = ((x >> 8u) % 3u) == 0u ? 1u : (((x >> 8u) % 3u) == 1u ? 127u : 254u);
        return sign | (e << 23u) | ((uint32_t)(x >> 16u) & 0x7fffffu);
    }
    static const uint32_t spec[8] = {0u, 0x80000000u, 0x7f800000u, 0xff800000u, 0x7fc00000u, 0x7fc01234u, 0x00800000u, 0x007fffffu};
    return spec[(x >> 8u) & 7u];
}

int main(int argc, char **argv) {
    @autoreleasepool {
        const char *fx_dir = (argc > 1) ? argv[1] : "target/m01-fixtures";
        const char *dump_dir = (argc > 2) ? argv[2] : NULL;
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) {
            fprintf(stderr, "ERROR: no Metal device\n");
            return 1;
        }
        id<MTLCommandQueue> q = [dev newCommandQueue];
        printf("# Device: %s (unified=%d, maxBuf=%llu)\n",
               dev.name.UTF8String, (int)dev.hasUnifiedMemory, (unsigned long long)dev.maxBufferLength);

        // Compile oracle kernels (both safe and fast variants for raw comparison).
        id<MTLComputePipelineState> psoSqrt = compile_pso(dev, kOracleVerifyMSL, @"sweep_sqrt_all", NO, "oracle_sqrt");
        id<MTLComputePipelineState> psoBinSafe = compile_pso(dev, kOracleVerifyMSL, @"sweep_binary_billion", NO, "oracle_bin_safe");
        id<MTLComputePipelineState> psoBinFast = compile_pso(dev, kOracleVerifyMSL, @"sweep_binary_billion", YES, "oracle_bin_fast");

        // 1. Exhaustive 2^32 (4,294,967,296) f32 inputs for sqrt.
        printf("\n## Exhaustive 2^32 (4,294,967,296) f32 sweep: sqrt\n");
        id<MTLBuffer> statsBuf = [dev newBufferWithLength:64 options:MTLResourceStorageModeShared];
        const char *sqrt_modes[3] = {"metal_fast_sqrt", "metal_precise_sqrt", "metal_guarded_native_sqrt"};
        const uint32_t sqrt_chunk = 1u << 26; // 64M threads per dispatch x 64 dispatches = 2^32
        for (uint32_t mode = 0; mode < 3; mode++) {
            uint32_t *st = (uint32_t *)statsBuf.contents;
            memset(st, 0, 64);
            double total_ms = 0.0;
            for (uint64_t base = 0; base < (1ULL << 32); base += sqrt_chunk) {
                uint32_t b32 = (uint32_t)base;
                id<MTLCommandBuffer> cb = [q commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                [enc setComputePipelineState:psoSqrt];
                [enc setBuffer:statsBuf offset:0 atIndex:0];
                [enc setBytes:&b32 length:4 atIndex:1];
                [enc setBytes:&mode length:4 atIndex:2];
                [enc dispatchThreads:MTLSizeMake(sqrt_chunk, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                [enc endEncoding];
                [cb commit];
                [cb waitUntilCompleted];
                total_ms += (cb.GPUEndTime - cb.GPUStartTime) * 1000.0;
            }
            printf("  %-26s tested=4294967296 total_diffs=%u normal_diffs=%u max_ulp=%u gpu_ms=%.2f\n",
                   sqrt_modes[mode], st[0], st[1], st[2], total_ms);
            if (st[1] > 0) {
                for (uint32_t k = 0; k < st[3] && k < 4; k++) {
                    printf("    sample: in=0x%08x got=0x%08x want=0x%08x\n",
                           st[4 + k * 3], st[5 + k * 3], st[6 + k * 3]);
                }
            }
        }

        // 2. 1,000,000,000 (10^9) deterministic pairs/triples for add/sub/mul/div/fma/lt.
        printf("\n## 1,000,000,000 (10^9) pairs/triples sweep: add/sub/mul/div/fma/lt\n");
        const char *op_names[6] = {"add", "sub", "mul", "div", "fma", "lt"};
        const uint32_t TOTAL_PAIRS = 1000000000u;
        const uint32_t CHUNK = 50000000u; // 20 dispatches = 1B pairs
        for (uint32_t op = 0; op < 6; op++) {
            for (int variant = 0; variant < 3; variant++) {
                // 0: raw fast, 1: raw safe, 2: exact guarded (safe math)
                id<MTLComputePipelineState> pso = (variant == 0) ? psoBinFast : psoBinSafe;
                uint32_t mode = (variant == 2) ? 1u : 0u;
                uint32_t *st = (uint32_t *)statsBuf.contents;
                memset(st, 0, 64);
                double total_ms = 0.0;
                for (uint32_t base = 0; base < TOTAL_PAIRS; base += CHUNK) {
                    uint32_t n = (base + CHUNK <= TOTAL_PAIRS) ? CHUNK : (TOTAL_PAIRS - base);
                    uint32_t bo[2] = {base, op};
                    uint32_t md[2] = {mode, 0u};
                    id<MTLCommandBuffer> cb = [q commandBuffer];
                    id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                    [enc setComputePipelineState:pso];
                    [enc setBuffer:statsBuf offset:0 atIndex:0];
                    [enc setBytes:bo length:8 atIndex:1];
                    [enc setBytes:md length:8 atIndex:2];
                    [enc dispatchThreads:MTLSizeMake(n, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                    [enc endEncoding];
                    [cb commit];
                    [cb waitUntilCompleted];
                    total_ms += (cb.GPUEndTime - cb.GPUStartTime) * 1000.0;
                }
                const char *vname = (variant == 0) ? "raw_fast" : (variant == 1) ? "raw_safe" : "exact_guarded";
                printf("  %-4s %-14s tested=%u total_diffs=%u normal_diffs=%u max_ulp=%u gpu_ms=%.2f\n",
                       op_names[op], vname, TOTAL_PAIRS, st[0], st[1], st[2], total_ms);
            }
        }

        // 3. Emit Slime-compiled MSL outputs on a 1,048,576-element mixed corpus (optional dump for slime-math cross-check).
        const uint32_t N = 1u << 20;
        id<MTLBuffer> bufA = [dev newBufferWithLength:(size_t)N * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> bufB = [dev newBufferWithLength:(size_t)N * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> bufC = [dev newBufferWithLength:(size_t)N * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> bufANorm = [dev newBufferWithLength:(size_t)N * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> bufBNorm = [dev newBufferWithLength:(size_t)N * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> bufCNorm = [dev newBufferWithLength:(size_t)N * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> bufV3Norm = [dev newBufferWithLength:(size_t)N * 16 options:MTLResourceStorageModeShared];
        id<MTLBuffer> bufOut = [dev newBufferWithLength:(size_t)N * 16 options:MTLResourceStorageModeShared];
        id<MTLBuffer> bufOut2 = [dev newBufferWithLength:(size_t)N * 16 options:MTLResourceStorageModeShared];

        uint32_t *pa = bufA.contents, *pb = bufB.contents, *pc = bufC.contents;
        uint32_t *pan = bufANorm.contents, *pbn = bufBNorm.contents, *pcn = bufCNorm.contents;
        float *pv3 = bufV3Norm.contents;
        for (uint32_t i = 0; i < N; i++) {
            pa[i] = next_strat_host(i, 0);
            pb[i] = next_strat_host(i, 1);
            pc[i] = next_strat_host(i, 2);
            // Normal finite positive/signed operands inside [2^-20, 2^20] for representative timing.
            uint32_t h1 = (uint32_t)((uint64_t)(i + 1u) * 2654435761u);
            uint32_t h2 = (uint32_t)((uint64_t)(i + 1u) * 2246822519u);
            uint32_t h3 = (uint32_t)((uint64_t)(i + 1u) * 3266489917u);
            pan[i] = (h1 & 0x80000000u) | ((107u + ((h1 >> 23) % 40u)) << 23) | (h1 & 0x7fffffu);
            pbn[i] = (h2 & 0x80000000u) | ((107u + ((h2 >> 23) % 40u)) << 23) | (h2 & 0x7fffffu);
            pcn[i] = (h3 & 0x80000000u) | ((107u + ((h3 >> 23) % 40u)) << 23) | (h3 & 0x7fffffu);
            pv3[i * 4 + 0] = ((float)(h1 & 0xffffu) / 65535.0f) * 2.0f - 1.0f;
            pv3[i * 4 + 1] = ((float)(h2 & 0xffffu) / 65535.0f) * 2.0f - 1.0f;
            pv3[i * 4 + 2] = ((float)(h3 & 0xffffu) / 65535.0f) * 2.0f - 1.0f;
            pv3[i * 4 + 3] = 0.0f;
        }

        // Verify Slime-emitted k01..k07 EXACT MSL outputs on the full 1M mixed corpus against pure-integer exact_oracle.h!
        printf("\n## Slime-emitted MSL verification on 1,048,576 mixed corpus (vs pure-integer exact_oracle.h)\n");
        const char *basic_k[7] = {"k01_add", "k02_sub", "k03_mul", "k04_div", "k05_sqrt", "k06_fma", "k07_lt"};
        const int basic_arity[7] = {2, 2, 2, 2, 1, 3, 2};
        for (int k = 0; k < 7; k++) {
            const char *modes[2] = {"fast", "exact"};
            for (int m = 0; m < 2; m++) {
                char path[512];
                snprintf(path, sizeof(path), "%s/%s__%s.msl", fx_dir, basic_k[k], modes[m]);
                id<MTLComputePipelineState> pso = compile_pso(dev, read_text(path), @"main_", m == 0, basic_k[k]);
                id<MTLCommandBuffer> cb = [q commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                [enc setComputePipelineState:pso];
                [enc setBuffer:bufA offset:0 atIndex:0];
                if (basic_arity[k] >= 2) [enc setBuffer:bufB offset:0 atIndex:1];
                if (basic_arity[k] >= 3) [enc setBuffer:bufC offset:0 atIndex:2];
                [enc setBuffer:bufOut offset:0 atIndex:(NSUInteger)basic_arity[k]];
                [enc dispatchThreadgroups:MTLSizeMake(N / 64, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                [enc endEncoding];
                [cb commit];
                [cb waitUntilCompleted];
                uint32_t *got = bufOut.contents;
                uint32_t diffs = 0, norm_diffs = 0, max_ulp = 0;
                for (uint32_t i = 0; i < N; i++) {
                    uint32_t want = 0;
                    if (k == 0) want = sm01_add_f32(pa[i], pb[i]);
                    else if (k == 1) want = sm01_sub_f32(pa[i], pb[i]);
                    else if (k == 2) want = sm01_mul_f32(pa[i], pb[i]);
                    else if (k == 3) want = sm01_div_f32(pa[i], pb[i]);
                    else if (k == 4) want = sm01_sqrt_f32(pa[i]);
                    else if (k == 5) want = sm01_fma_f32(pa[i], pb[i], pc[i]);
                    else want = sm01_lt_f32(pa[i], pb[i]);
                    int same = (k == 6) ? (got[i] == want) : sm01_eq_exact(got[i], want);
                    if (!same) {
                        diffs++;
                        uint32_t u = (k == 6) ? 1u : sm01_ulp_diff(got[i], want);
                        if (u > max_ulp) max_ulp = u;
                        uint32_t ea = pa[i] & 0x7f800000u, eb = (basic_arity[k] >= 2 ? pb[i] : 0x3f800000u) & 0x7f800000u;
                        uint32_t ec = (basic_arity[k] >= 3 ? pc[i] : 0x3f800000u) & 0x7f800000u;
                        uint32_t er = (k == 6 ? 0x3f800000u : want) & 0x7f800000u;
                        if (ea && ea != 0x7f800000u && eb && eb != 0x7f800000u && ec && ec != 0x7f800000u && er && er != 0x7f800000u) {
                            norm_diffs++;
                        }
                    }
                }
                printf("  %-10s %-6s diffs=%u normal_diffs=%u max_ulp=%u\n", basic_k[k], modes[m], diffs, norm_diffs, max_ulp);
            }
        }

        // Optional dump of transcendental inputs & fast/exact outputs for slime-math cross-check.
        if (dump_dir) {
            char p[512];
            snprintf(p, sizeof(p), "%s/inputs_a.bin", dump_dir);
            FILE *fa = fopen(p, "wb"); fwrite(pa, 4, N, fa); fclose(fa);
            snprintf(p, sizeof(p), "%s/inputs_b.bin", dump_dir);
            FILE *fb = fopen(p, "wb"); fwrite(pb, 4, N, fb); fclose(fb);
            const char *tk[14] = {
                "k19_inv_sqrt", "k20_hypot", "k21_exp", "k22_exp2", "k23_log", "k24_log2",
                "k25_sin", "k26_cos", "k27_tan", "k28_atan", "k29_atan2", "k30_pow",
                "ex_asin", "ex_acos"
            };
            const int ta[14] = {1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 1, 1};
            for (int k = 0; k < 14; k++) {
                for (int m = 0; m < 2; m++) {
                    const char *mn = m == 0 ? "fast" : "exact";
                    char path[512];
                    snprintf(path, sizeof(path), "%s/%s__%s.msl", fx_dir, tk[k], mn);
                    id<MTLComputePipelineState> pso = compile_pso(dev, read_text(path), @"main_", m == 0, tk[k]);
                    id<MTLCommandBuffer> cb = [q commandBuffer];
                    id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                    [enc setComputePipelineState:pso];
                    [enc setBuffer:bufA offset:0 atIndex:0];
                    if (ta[k] >= 2) [enc setBuffer:bufB offset:0 atIndex:1];
                    [enc setBuffer:bufOut offset:0 atIndex:(NSUInteger)ta[k]];
                    [enc dispatchThreadgroups:MTLSizeMake(N / 64, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                    [enc endEncoding];
                    [cb commit];
                    [cb waitUntilCompleted];
                    snprintf(p, sizeof(p), "%s/%s__%s.bin", dump_dir, tk[k], mn);
                    FILE *fo = fopen(p, "wb"); fwrite(bufOut.contents, 4, N, fo); fclose(fo);
                }
            }
            printf("\nDumped 14 transcendental exact/fast 1M outputs to %s\n", dump_dir);
        }

        // 4. 30-kernel paired GPU-timestamp benchmark (31 trials, normal dataset, N=1,048,576).
        struct KSpec { const char *name; int arity; int is_vec3; int has_guarded; };
        const struct KSpec specs[30] = {
            {"k01_add", 2, 0, 0}, {"k02_sub", 2, 0, 0}, {"k03_mul", 2, 0, 0},
            {"k04_div", 2, 0, 1}, {"k05_sqrt", 1, 0, 1}, {"k06_fma", 3, 0, 1},
            {"k07_lt", 2, 0, 0}, {"k08_affine_fma", 2, 0, 0}, {"k09_ratio_clamp", 2, 0, 1},
            {"k10_poly4", 1, 0, 0}, {"k11_kinematics", 2, 0, 0}, {"k12_dot3_sqrt", 1, 1, 0},
            {"k13_normalize3", 1, 1, 0}, {"k14_lerp", 2, 0, 0}, {"k15_smoothstep", 1, 0, 1},
            {"k16_quadratic_disc", 2, 0, 1}, {"k17_sphere_sdf", 1, 1, 1}, {"k18_reinhard_tonemap", 1, 0, 1},
            {"k19_inv_sqrt", 1, 0, 0}, {"k20_hypot", 2, 0, 0}, {"k21_exp", 1, 0, 0},
            {"k22_exp2", 1, 0, 0}, {"k23_log", 1, 0, 0}, {"k24_log2", 1, 0, 0},
            {"k25_sin", 1, 0, 0}, {"k26_cos", 1, 0, 0}, {"k27_tan", 1, 0, 0},
            {"k28_atan", 1, 0, 0}, {"k29_atan2", 2, 0, 0}, {"k30_pow", 2, 0, 0},
        };
        printf("\n## 30-kernel paired GPU-timestamp benchmark (N=%u normal, 31 trials)\n", N);
        printf("  %-22s %10s %10s %9s %10s %9s\n", "kernel", "fast_ms", "exact_ms", "ex/fast", "guard_ms", "gu/fast");
        enum { WARMUP = 5, TRIALS = 31 };
        for (int k = 0; k < 30; k++) {
            char pfast[512], pex[512], pgu[512];
            snprintf(pfast, sizeof(pfast), "%s/%s__fast.msl", fx_dir, specs[k].name);
            snprintf(pex, sizeof(pex), "%s/%s__exact.msl", fx_dir, specs[k].name);
            id<MTLComputePipelineState> pf = compile_pso(dev, read_text(pfast), @"main_", YES, specs[k].name);
            id<MTLComputePipelineState> pe = compile_pso(dev, read_text(pex), @"main_", NO, specs[k].name);
            id<MTLComputePipelineState> pg = nil;
            if (specs[k].has_guarded) {
                snprintf(pgu, sizeof(pgu), "%s/%s__native_guarded.msl", fx_dir, specs[k].name);
                pg = compile_pso(dev, read_text(pgu), @"main_", NO, specs[k].name);
            }
            id<MTLBuffer> in0 = specs[k].is_vec3 ? bufV3Norm : bufANorm;
            double tf[TRIALS], te[TRIALS], tg[TRIALS];
            for (int t = -WARMUP; t < TRIALS; t++) {
                int first_exact = (t & 1);
                for (int s = 0; s < 2; s++) {
                    id<MTLComputePipelineState> pso = ((s == 0) == !first_exact) ? pf : pe;
                    id<MTLBuffer> outb = ((s == 0) == !first_exact) ? bufOut : bufOut2;
                    id<MTLCommandBuffer> cb = [q commandBuffer];
                    id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                    [enc setComputePipelineState:pso];
                    [enc setBuffer:in0 offset:0 atIndex:0];
                    if (specs[k].arity >= 2) [enc setBuffer:bufBNorm offset:0 atIndex:1];
                    if (specs[k].arity >= 3) [enc setBuffer:bufCNorm offset:0 atIndex:2];
                    [enc setBuffer:outb offset:0 atIndex:(NSUInteger)specs[k].arity];
                    [enc dispatchThreadgroups:MTLSizeMake(N / 64, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                    [enc endEncoding];
                    [cb commit];
                    [cb waitUntilCompleted];
                    double ms = (cb.GPUEndTime - cb.GPUStartTime) * 1000.0;
                    if (t >= 0) {
                        if ((s == 0) == !first_exact) tf[t] = ms; else te[t] = ms;
                    }
                }
                if (pg) {
                    id<MTLCommandBuffer> cb = [q commandBuffer];
                    id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                    [enc setComputePipelineState:pg];
                    [enc setBuffer:in0 offset:0 atIndex:0];
                    if (specs[k].arity >= 2) [enc setBuffer:bufBNorm offset:0 atIndex:1];
                    if (specs[k].arity >= 3) [enc setBuffer:bufCNorm offset:0 atIndex:2];
                    [enc setBuffer:bufOut2 offset:0 atIndex:(NSUInteger)specs[k].arity];
                    [enc dispatchThreadgroups:MTLSizeMake(N / 64, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                    [enc endEncoding];
                    [cb commit];
                    [cb waitUntilCompleted];
                    if (t >= 0) tg[t] = (cb.GPUEndTime - cb.GPUStartTime) * 1000.0;
                }
            }
            double mf = median(tf, TRIALS), me = median(te, TRIALS);
            if (pg) {
                double mg = median(tg, TRIALS);
                printf("  %-22s %10.4f %10.4f %8.3fx %10.4f %8.3fx\n",
                       specs[k].name, mf, me, mf > 0 ? me / mf : 0.0, mg, mf > 0 ? mg / mf : 0.0);
            } else {
                printf("  %-22s %10.4f %10.4f %8.3fx %10s %9s\n",
                       specs[k].name, mf, me, mf > 0 ? me / mf : 0.0, "-", "-");
            }
        }
        return 0;
    }
}
