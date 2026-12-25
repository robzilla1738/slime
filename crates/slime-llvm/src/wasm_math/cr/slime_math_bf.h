/* Stack-allocated arbitrary-precision binary float (256..4096 bits) mirroring bf.rs. */
#pragma once
#include <stdint.h>

#define SLIME_BF_MAX_WORDS 64

typedef struct {
    int neg;
    int zero;
    int64_t exp;
    int len;
    uint64_t limbs[SLIME_BF_MAX_WORDS];
} slime_bf_t;

void slime_bf_zero(slime_bf_t *out, int len);
void slime_bf_copy(slime_bf_t *dst, const slime_bf_t *src);
void slime_bf_from_u64(slime_bf_t *out, uint64_t val, int len);
void slime_bf_from_i64(slime_bf_t *out, int64_t val, int len);
void slime_bf_from_f64(slime_bf_t *out, double x, int len);
void slime_bf_pi(slime_bf_t *out, int len);
void slime_bf_ln2(slime_bf_t *out, int len);
void slime_bf_neg(slime_bf_t *x);
void slime_bf_scale2(slime_bf_t *x, int64_t k);
void slime_bf_add(slime_bf_t *out, const slime_bf_t *a, const slime_bf_t *b, int len);
void slime_bf_sub(slime_bf_t *out, const slime_bf_t *a, const slime_bf_t *b, int len);
void slime_bf_mul(slime_bf_t *out, const slime_bf_t *a, const slime_bf_t *b, int len);
void slime_bf_div_u64(slime_bf_t *out, const slime_bf_t *a, uint64_t d, int len);
void slime_bf_recip(slime_bf_t *out, const slime_bf_t *a, int len);
void slime_bf_div(slime_bf_t *out, const slime_bf_t *a, const slime_bf_t *b, int len);
void slime_bf_sqrt(slime_bf_t *out, const slime_bf_t *a, int len);
double slime_bf_to_f64_exact(const slime_bf_t *a);
float slime_bf_to_f32_exact(const slime_bf_t *a);
int slime_bf_round_f64_checked(const slime_bf_t *a, int64_t err_exp, double *out);
int slime_bf_round_f32_checked(const slime_bf_t *a, int64_t err_exp, float *out);
void slime_bf_reduce_pio2(double x, int len, int *quad_out, slime_bf_t *r_out, int64_t *err_out);
void slime_bf_exp(slime_bf_t *out, int64_t *err_out, const slime_bf_t *x, int len);
void slime_bf_log(slime_bf_t *out, int64_t *err_out, const slime_bf_t *x, int len);
void slime_bf_sincos(slime_bf_t *s_out, slime_bf_t *c_out, int64_t *err_out, const slime_bf_t *r, int len);
void slime_bf_atan(slime_bf_t *out, int64_t *err_out, const slime_bf_t *x, int len);
double slime_bf_pow_int_f64(int neg_res, double x, uint64_t y_abs, int y_neg);
double slime_bf_pow_ziv_f64(double x, double y);
float slime_bf_pow_ziv_f32(float x, float y);
