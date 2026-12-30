/* Freestanding correctly-rounded IEEE-754 f32/f64 math API (zero host imports). */
#pragma once
#include <stdint.h>

#define SLIME_CANON_NAN_F32_BITS 0x7fc00000u
#define SLIME_CANON_NAN_F64_BITS 0x7ff8000000000000ULL

static inline float slime_u32_to_f32(uint32_t u) {
    union { uint32_t u; float f; } v = { u };
    return v.f;
}

static inline uint32_t slime_f32_to_u32(float f) {
    union { float f; uint32_t u; } v = { f };
    return v.u;
}

static inline double slime_u64_to_f64(uint64_t u) {
    union { uint64_t u; double f; } v = { u };
    return v.f;
}

static inline uint64_t slime_f64_to_u64(double f) {
    union { double f; uint64_t u; } v = { f };
    return v.u;
}

static inline float slime_canon_f32(float x) {
    uint32_t u = slime_f32_to_u32(x);
    return slime_u32_to_f32(((u & 0x7fffffffu) > 0x7f800000u) ? SLIME_CANON_NAN_F32_BITS : u);
}

static inline double slime_canon_f64(double x) {
    uint64_t u = slime_f64_to_u64(x);
    return slime_u64_to_f64(((u & 0x7fffffffffffffffULL) > 0x7ff0000000000000ULL) ? SLIME_CANON_NAN_F64_BITS : u);
}

/* f32 functions */
float __slime_cr_sqrtf(float x);
float __slime_cr_fmaf(float a, float b, float c);
float __slime_cr_soft_fmaf(float a, float b, float c);
float __slime_cr_expf(float x);
float __slime_cr_logf(float x);
float __slime_cr_log2f(float x);
float __slime_cr_powf(float x, float y);
float __slime_cr_sinf(float x);
float __slime_cr_cosf(float x);
float __slime_cr_tanf(float x);
float __slime_cr_atanf(float x);
float __slime_cr_atan2f(float y, float x);
float __slime_cr_asinf(float x);
float __slime_cr_acosf(float x);
float __slime_cr_fmodf(float x, float y);

/* f64 functions */
double __slime_cr_sqrt(double x);
double __slime_cr_fma(double a, double b, double c);
double __slime_cr_soft_fma(double a, double b, double c);
double __slime_cr_exp(double x);
double __slime_cr_log(double x);
double __slime_cr_log2(double x);
double __slime_cr_pow(double x, double y);
double __slime_cr_sin(double x);
double __slime_cr_cos(double x);
double __slime_cr_tan(double x);
double __slime_cr_atan(double x);
double __slime_cr_atan2(double y, double x);
double __slime_cr_asin(double x);
double __slime_cr_acos(double x);
double __slime_cr_fmod(double x, double y);

/* f16 and bf16 functions */
float __slime_cr_f16_to_f32(uint16_t bits);
double __slime_cr_f16_to_f64(uint16_t bits);
uint16_t __slime_cr_f32_to_f16(float x);
uint16_t __slime_cr_f64_to_f16(double x);
uint16_t __slime_cr_f16_add(uint16_t a, uint16_t b);
uint16_t __slime_cr_f16_sub(uint16_t a, uint16_t b);
uint16_t __slime_cr_f16_mul(uint16_t a, uint16_t b);
uint16_t __slime_cr_f16_div(uint16_t a, uint16_t b);
uint16_t __slime_cr_f16_rem(uint16_t a, uint16_t b);
uint16_t __slime_cr_f16_sqrt(uint16_t a);
uint16_t __slime_cr_f16_min(uint16_t a, uint16_t b);
uint16_t __slime_cr_f16_max(uint16_t a, uint16_t b);

float __slime_cr_bf16_to_f32(uint16_t bits);
double __slime_cr_bf16_to_f64(uint16_t bits);
uint16_t __slime_cr_f32_to_bf16(float x);
uint16_t __slime_cr_f64_to_bf16(double x);
uint16_t __slime_cr_bf16_add(uint16_t a, uint16_t b);
uint16_t __slime_cr_bf16_sub(uint16_t a, uint16_t b);
uint16_t __slime_cr_bf16_mul(uint16_t a, uint16_t b);
uint16_t __slime_cr_bf16_div(uint16_t a, uint16_t b);
uint16_t __slime_cr_bf16_rem(uint16_t a, uint16_t b);
uint16_t __slime_cr_bf16_sqrt(uint16_t a);
uint16_t __slime_cr_bf16_min(uint16_t a, uint16_t b);
uint16_t __slime_cr_bf16_max(uint16_t a, uint16_t b);
