// E01 independent IEEE-754 binary32 oracle (integer only).
//
// Every function takes and returns raw f32 bit patterns and uses integer
// arithmetic only. Host floating-point instructions are never used, so the
// results are independent of the CPU under test and of the GPU shader.
#ifndef E01_ORACLE_H
#define E01_ORACLE_H

#include <stdint.h>

#define E01_QNAN 0x7fc00000u

static inline int e01_is_nan(uint32_t b) {
    return (b & 0x7f800000u) == 0x7f800000u && (b & 0x007fffffu) != 0;
}
static inline int e01_is_inf(uint32_t b) {
    return (b & 0x7fffffffu) == 0x7f800000u;
}
static inline int e01_is_zero(uint32_t b) {
    return (b & 0x7fffffffu) == 0;
}

uint32_t e01_add(uint32_t a, uint32_t b);
uint32_t e01_mul(uint32_t a, uint32_t b);
uint32_t e01_div(uint32_t a, uint32_t b);
uint32_t e01_sqrt(uint32_t a);
uint32_t e01_fma(uint32_t a, uint32_t b, uint32_t c);
uint32_t e01_lt(uint32_t a, uint32_t b);

#endif
