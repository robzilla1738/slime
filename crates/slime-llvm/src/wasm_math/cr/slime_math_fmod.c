/* Freestanding exact IEEE-754 binary fmod/fmodf with canonical quiet NaNs.
 * Bit-identical counterpart to crates/slime-math/src/fmod.rs (zero host imports). */
#include "slime_math.h"

float __slime_cr_fmodf(float x, float y) {
    uint32_t ux = slime_f32_to_u32(x);
    uint32_t uy = slime_f32_to_u32(y);
    uint32_t sx = ux & 0x80000000u;
    uint32_t ax = ux & 0x7fffffffu;
    uint32_t ay = uy & 0x7fffffffu;

    if (ax >= 0x7f800000u || ay > 0x7f800000u || ay == 0u) {
        return slime_u32_to_f32(SLIME_CANON_NAN_F32_BITS);
    }
    if (ax <= ay) {
        if (ax == ay) {
            return slime_u32_to_f32(sx);
        }
        return x;
    }

    int32_t ex = (int32_t)(ax >> 23);
    uint32_t mx = ax & 0x007fffffu;
    if (ex == 0) {
        int32_t shift = (int32_t)__builtin_clz(mx) - 8;
        mx <<= shift;
        ex = 1 - shift;
    } else {
        mx |= 0x00800000u;
    }

    int32_t ey = (int32_t)(ay >> 23);
    uint32_t my = ay & 0x007fffffu;
    if (ey == 0) {
        int32_t shift = (int32_t)__builtin_clz(my) - 8;
        my <<= shift;
        ey = 1 - shift;
    } else {
        my |= 0x00800000u;
    }

    while (ex > ey) {
        if (mx >= my) {
            mx -= my;
            if (mx == 0u) {
                return slime_u32_to_f32(sx);
            }
        }
        mx <<= 1;
        ex -= 1;
    }
    if (mx >= my) {
        mx -= my;
        if (mx == 0u) {
            return slime_u32_to_f32(sx);
        }
    }

    int32_t shift = (int32_t)__builtin_clz(mx) - 8;
    mx <<= shift;
    ex -= shift;
    ux = (ex > 0) ? (((uint32_t)ex << 23) | (mx & 0x007fffffu)) : (mx >> (uint32_t)(1 - ex));
    return slime_u32_to_f32(sx | ux);
}

double __slime_cr_fmod(double x, double y) {
    uint64_t ux = slime_f64_to_u64(x);
    uint64_t uy = slime_f64_to_u64(y);
    uint64_t sx = ux & 0x8000000000000000ULL;
    uint64_t ax = ux & 0x7fffffffffffffffULL;
    uint64_t ay = uy & 0x7fffffffffffffffULL;

    if (ax >= 0x7ff0000000000000ULL || ay > 0x7ff0000000000000ULL || ay == 0ULL) {
        return slime_u64_to_f64(SLIME_CANON_NAN_F64_BITS);
    }
    if (ax <= ay) {
        if (ax == ay) {
            return slime_u64_to_f64(sx);
        }
        return x;
    }

    int32_t ex = (int32_t)(ax >> 52);
    uint64_t mx = ax & 0x000fffffffffffffULL;
    if (ex == 0) {
        int32_t shift = (int32_t)__builtin_clzll(mx) - 11;
        mx <<= shift;
        ex = 1 - shift;
    } else {
        mx |= 0x0010000000000000ULL;
    }

    int32_t ey = (int32_t)(ay >> 52);
    uint64_t my = ay & 0x000fffffffffffffULL;
    if (ey == 0) {
        int32_t shift = (int32_t)__builtin_clzll(my) - 11;
        my <<= shift;
        ey = 1 - shift;
    } else {
        my |= 0x0010000000000000ULL;
    }

    while (ex > ey) {
        if (mx >= my) {
            mx -= my;
            if (mx == 0ULL) {
                return slime_u64_to_f64(sx);
            }
        }
        mx <<= 1;
        ex -= 1;
    }
    if (mx >= my) {
        mx -= my;
        if (mx == 0ULL) {
            return slime_u64_to_f64(sx);
        }
    }

    int32_t shift = (int32_t)__builtin_clzll(mx) - 11;
    mx <<= shift;
    ex -= shift;
    ux = (ex > 0) ? (((uint64_t)ex << 52) | (mx & 0x000fffffffffffffULL)) : (mx >> (uint32_t)(1 - ex));
    return slime_u64_to_f64(sx | ux);
}
