#import <Foundation/Foundation.h>
#import <Accelerate/Accelerate.h>
#import <Metal/Metal.h>
#import <MetalPerformanceShaders/MetalPerformanceShaders.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

extern void scalar_gemm_f64(
    int m, int n, int k, double alpha,
    const double *a, int lda, int trans_a,
    const double *b, int ldb, int trans_b,
    double beta, double *c, int ldc);
extern void scalar_gemm_f32(
    int m, int n, int k, float alpha,
    const float *a, int lda, int trans_a,
    const float *b, int ldb, int trans_b,
    float beta, float *c, int ldc);
extern void scalar_bmm_f32(
    int batch, int m, int n, int k, float alpha,
    const float *a, size_t stride_ba, int lda, int trans_a,
    const float *b, size_t stride_bb, int ldb, int trans_b,
    float beta, float *c, size_t stride_bc, int ldc);
extern void scalar_stencil3x3_f32(
    const float *src, int h, int w, int stride_y,
    const float kernel[9], int mode, float *dst);
extern void scalar_conv2d_nchw_f32(
    const float *in, int n, int cin, int h_in, int w_in,
    const float *w, int cout, int kh, int kw, const float *bias,
    int sh, int sw, int ph, int pw, int dh, int dw,
    float *out, int h_out, int w_out);
extern void scalar_fused_affine_silu_f32(
    const float *x, size_t n, float scale, float bias, float *y);
extern void scalar_spmv_csr_f32(
    int rows, const uint32_t *row_ptr, const uint32_t *col_idx, const float *vals,
    const float *x, float *y);
extern double scalar_sum_neumaier_f64(const float *x, size_t n);
extern void scalar_dft_f64(
    const double *re_in, const double *im_in, int n, int inverse,
    double *re_out, double *im_out);

extern void simd_gemm_f32(
    int m, int n, int k, float alpha,
    const float *a, int lda, int trans_a,
    const float *b, int ldb, int trans_b,
    float beta, float *c, int ldc);
extern void simd_fused_affine_silu_f32(
    const float *x, size_t n, float scale, float bias, float *y);
extern void simd_stencil3x3_f32_clamp(
    const float *src, int h, int w, int stride_y,
    const float k[9], float *dst);

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec / 1.0e6;
}

static int cmp_double(const void *a, const void *b) {
    double da = *(const double *)a, db = *(const double *)b;
    return (da > db) - (da < db);
}

static double median_of(double *arr, int n) {
    qsort(arr, (size_t)n, sizeof(double), cmp_double);
    if (n % 2 == 1) return arr[n / 2];
    return 0.5 * (arr[n / 2 - 1] + arr[n / 2]);
}

static uint64_t rng_state = 0x9e3779b97f4a7c15ULL;
static float rand_f32(void) {
    uint64_t x = rng_state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    rng_state = x;
    uint32_t u = (uint32_t)((x * 2685821657736338717ULL) >> 40);
    return ((float)u / 8388608.0f) - 1.0f;
}

typedef struct {
    double max_abs;
    double max_rel;
    double l2_rel;
    double rmse;
    size_t non_finite;
} ErrStats;

static ErrStats compare_f32_vs_f64(const float *actual, const double *ref, size_t n) {
    ErrStats e = {0};
    double sq_err = 0.0, sq_ref = 0.0;
    for (size_t i = 0; i < n; i++) {
        double a = (double)actual[i];
        double r = ref[i];
        if (!isfinite(a) || !isfinite(r)) {
            e.non_finite++;
            continue;
        }
        double d = fabs(a - r);
        double denom = fabs(r);
        double rel = (denom > 1.0e-12) ? (d / denom) : d;
        if (d > e.max_abs) e.max_abs = d;
        if (rel > e.max_rel) e.max_rel = rel;
        sq_err += d * d;
        sq_ref += r * r;
    }
    e.rmse = (n > 0) ? sqrt(sq_err / (double)n) : 0.0;
    e.l2_rel = (sq_ref > 0.0) ? (sqrt(sq_err) / sqrt(sq_ref)) : sqrt(sq_err);
    return e;
}

static ErrStats compare_f32_vs_f32(const float *actual, const float *ref, size_t n) {
    ErrStats e = {0};
    double sq_err = 0.0, sq_ref = 0.0;
    for (size_t i = 0; i < n; i++) {
        double a = (double)actual[i];
        double r = (double)ref[i];
        if (!isfinite(a) || !isfinite(r)) {
            e.non_finite++;
            continue;
        }
        double d = fabs(a - r);
        double denom = fabs(r);
        double rel = (denom > 1.0e-7) ? (d / denom) : d;
        if (d > e.max_abs) e.max_abs = d;
        if (rel > e.max_rel) e.max_rel = rel;
        sq_err += d * d;
        sq_ref += r * r;
    }
    e.rmse = (n > 0) ? sqrt(sq_err / (double)n) : 0.0;
    e.l2_rel = (sq_ref > 0.0) ? (sqrt(sq_err) / sqrt(sq_ref)) : sqrt(sq_err);
    return e;
}

static NSString *const kMetalSource = @
"#include <metal_stdlib>\n"
"using namespace metal;\n"
"\n"
"struct GemmParams {\n"
"    int m, n, k;\n"
"    int lda, ldb, ldc;\n"
"    int trans_a, trans_b;\n"
"    float alpha, beta;\n"
"    uint stride_ba, stride_bb, stride_bc;\n"
"};\n"
"\n"
"kernel void peak_fma_f32(\n"
"    device float *out [[buffer(0)]],\n"
"    constant uint &iters [[buffer(1)]],\n"
"    uint gid [[thread_position_in_grid]])\n"
"{\n"
"    float a0 = 1.0001f + float(gid & 7u) * 0.0001f;\n"
"    float a1 = 1.0002f, a2 = 1.0003f, a3 = 1.0004f;\n"
"    float a4 = 1.0005f, a5 = 1.0006f, a6 = 1.0007f, a7 = 1.0008f;\n"
"    float b = 0.9999f, c = 0.0001f;\n"
"    for (uint i = 0; i < iters; i++) {\n"
"        a0 = fma(a0, b, c); a1 = fma(a1, b, c); a2 = fma(a2, b, c); a3 = fma(a3, b, c);\n"
"        a4 = fma(a4, b, c); a5 = fma(a5, b, c); a6 = fma(a6, b, c); a7 = fma(a7, b, c);\n"
"        a0 = fma(a0, b, c); a1 = fma(a1, b, c); a2 = fma(a2, b, c); a3 = fma(a3, b, c);\n"
"        a4 = fma(a4, b, c); a5 = fma(a5, b, c); a6 = fma(a6, b, c); a7 = fma(a7, b, c);\n"
"    }\n"
"    out[gid] = a0 + a1 + a2 + a3 + a4 + a5 + a6 + a7;\n"
"}\n"
"\n"
"/* High-throughput FP32 tiled simdgroup_float8x8 GEMM (64x64x32 tile, 4 simdgroups = 128 threads).\n"
"   Supports arbitrary M, N, K (safe tail bounds check), transA/transB, and batched strides. */\n"
"kernel void gemm_f32_simdgroup(\n"
"    device const float *A [[buffer(0)]],\n"
"    device const float *B [[buffer(1)]],\n"
"    device float *C [[buffer(2)]],\n"
"    constant GemmParams &p [[buffer(3)]],\n"
"    uint3 tgid [[threadgroup_position_in_grid]],\n"
"    uint tid [[thread_index_in_threadgroup]],\n"
"    uint sgid [[simdgroup_index_in_threadgroup]])\n"
"{\n"
"    const int BM = 64, BN = 64, BK = 32;\n"
"    const int PAD = 4;\n"
"    threadgroup float smem[BM * (BK + PAD) + BK * (BN + PAD)];\n"
"    threadgroup float *As = smem;\n"
"    threadgroup float *Bs = smem + BM * (BK + PAD);\n"
"    int row_base = int(tgid.y) * BM;\n"
"    int col_base = int(tgid.x) * BN;\n"
"    device const float *Ab = A + size_t(tgid.z) * p.stride_ba;\n"
"    device const float *Bb = B + size_t(tgid.z) * p.stride_bb;\n"
"    device float *Cb = C + size_t(tgid.z) * p.stride_bc;\n"
"\n"
"    int sg_row = int(sgid / 2u) * 32;\n"
"    int sg_col = int(sgid % 2u) * 32;\n"
"\n"
"    simdgroup_float8x8 acc00 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
"    simdgroup_float8x8 acc01 = acc00, acc02 = acc00, acc03 = acc00;\n"
"    simdgroup_float8x8 acc10 = acc00, acc11 = acc00, acc12 = acc00, acc13 = acc00;\n"
"    simdgroup_float8x8 acc20 = acc00, acc21 = acc00, acc22 = acc00, acc23 = acc00;\n"
"    simdgroup_float8x8 acc30 = acc00, acc31 = acc00, acc32 = acc00, acc33 = acc00;\n"
"\n"
"    bool fast_full = (p.trans_a == 0 && p.trans_b == 0 &&\n"
"                      row_base + BM <= p.m && col_base + BN <= p.n);\n"
"\n"
"    for (int k0 = 0; k0 < p.k; k0 += BK) {\n"
"        if (fast_full && k0 + BK <= p.k) {\n"
"            for (int idx = int(tid); idx < BM * BK; idx += 128) {\n"
"                int lr = idx / BK;\n"
"                int lc = idx % BK;\n"
"                As[lr * (BK + PAD) + lc] = Ab[size_t(row_base + lr) * p.lda + (k0 + lc)];\n"
"            }\n"
"            for (int idx = int(tid); idx < BK * BN; idx += 128) {\n"
"                int lr = idx / BN;\n"
"                int lc = idx % BN;\n"
"                Bs[lr * (BN + PAD) + lc] = Bb[size_t(k0 + lr) * p.ldb + (col_base + lc)];\n"
"            }\n"
"        } else {\n"
"            for (int idx = int(tid); idx < BM * BK; idx += 128) {\n"
"                int lr = idx / BK;\n"
"                int lc = idx % BK;\n"
"                int gr = row_base + lr;\n"
"                int gk = k0 + lc;\n"
"                float v = 0.0f;\n"
"                if (gr < p.m && gk < p.k) {\n"
"                    v = p.trans_a ? Ab[size_t(gk) * p.lda + gr] : Ab[size_t(gr) * p.lda + gk];\n"
"                }\n"
"                As[lr * (BK + PAD) + lc] = v;\n"
"            }\n"
"            for (int idx = int(tid); idx < BK * BN; idx += 128) {\n"
"                int lr = idx / BN;\n"
"                int lc = idx % BN;\n"
"                int gk = k0 + lr;\n"
"                int gc = col_base + lc;\n"
"                float v = 0.0f;\n"
"                if (gk < p.k && gc < p.n) {\n"
"                    v = p.trans_b ? Bb[size_t(gc) * p.ldb + gk] : Bb[size_t(gk) * p.ldb + gc];\n"
"                }\n"
"                Bs[lr * (BN + PAD) + lc] = v;\n"
"            }\n"
"        }\n"
"        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"\n"
"        for (int kk = 0; kk < BK; kk += 8) {\n"
"            simdgroup_float8x8 a0, a1, a2, a3, b0, b1, b2, b3;\n"
"            simdgroup_load(a0, As + (sg_row + 0)  * (BK + PAD) + kk, BK + PAD);\n"
"            simdgroup_load(a1, As + (sg_row + 8)  * (BK + PAD) + kk, BK + PAD);\n"
"            simdgroup_load(a2, As + (sg_row + 16) * (BK + PAD) + kk, BK + PAD);\n"
"            simdgroup_load(a3, As + (sg_row + 24) * (BK + PAD) + kk, BK + PAD);\n"
"            simdgroup_load(b0, Bs + kk * (BN + PAD) + (sg_col + 0),  BN + PAD);\n"
"            simdgroup_load(b1, Bs + kk * (BN + PAD) + (sg_col + 8),  BN + PAD);\n"
"            simdgroup_load(b2, Bs + kk * (BN + PAD) + (sg_col + 16), BN + PAD);\n"
"            simdgroup_load(b3, Bs + kk * (BN + PAD) + (sg_col + 24), BN + PAD);\n"
"            simdgroup_multiply_accumulate(acc00, a0, b0, acc00); simdgroup_multiply_accumulate(acc01, a0, b1, acc01);\n"
"            simdgroup_multiply_accumulate(acc02, a0, b2, acc02); simdgroup_multiply_accumulate(acc03, a0, b3, acc03);\n"
"            simdgroup_multiply_accumulate(acc10, a1, b0, acc10); simdgroup_multiply_accumulate(acc11, a1, b1, acc11);\n"
"            simdgroup_multiply_accumulate(acc12, a1, b2, acc12); simdgroup_multiply_accumulate(acc13, a1, b3, acc13);\n"
"            simdgroup_multiply_accumulate(acc20, a2, b0, acc20); simdgroup_multiply_accumulate(acc21, a2, b1, acc21);\n"
"            simdgroup_multiply_accumulate(acc22, a2, b2, acc22); simdgroup_multiply_accumulate(acc23, a2, b3, acc23);\n"
"            simdgroup_multiply_accumulate(acc30, a3, b0, acc30); simdgroup_multiply_accumulate(acc31, a3, b1, acc31);\n"
"            simdgroup_multiply_accumulate(acc32, a3, b2, acc32); simdgroup_multiply_accumulate(acc33, a3, b3, acc33);\n"
"        }\n"
"        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"    }\n"
"\n"
"    if (fast_full && p.alpha == 1.0f && p.beta == 0.0f) {\n"
"        simdgroup_store(acc00, Cb + size_t(row_base + sg_row + 0)  * p.ldc + (col_base + sg_col + 0),  p.ldc);\n"
"        simdgroup_store(acc01, Cb + size_t(row_base + sg_row + 0)  * p.ldc + (col_base + sg_col + 8),  p.ldc);\n"
"        simdgroup_store(acc02, Cb + size_t(row_base + sg_row + 0)  * p.ldc + (col_base + sg_col + 16), p.ldc);\n"
"        simdgroup_store(acc03, Cb + size_t(row_base + sg_row + 0)  * p.ldc + (col_base + sg_col + 24), p.ldc);\n"
"        simdgroup_store(acc10, Cb + size_t(row_base + sg_row + 8)  * p.ldc + (col_base + sg_col + 0),  p.ldc);\n"
"        simdgroup_store(acc11, Cb + size_t(row_base + sg_row + 8)  * p.ldc + (col_base + sg_col + 8),  p.ldc);\n"
"        simdgroup_store(acc12, Cb + size_t(row_base + sg_row + 8)  * p.ldc + (col_base + sg_col + 16), p.ldc);\n"
"        simdgroup_store(acc13, Cb + size_t(row_base + sg_row + 8)  * p.ldc + (col_base + sg_col + 24), p.ldc);\n"
"        simdgroup_store(acc20, Cb + size_t(row_base + sg_row + 16) * p.ldc + (col_base + sg_col + 0),  p.ldc);\n"
"        simdgroup_store(acc21, Cb + size_t(row_base + sg_row + 16) * p.ldc + (col_base + sg_col + 8),  p.ldc);\n"
"        simdgroup_store(acc22, Cb + size_t(row_base + sg_row + 16) * p.ldc + (col_base + sg_col + 16), p.ldc);\n"
"        simdgroup_store(acc23, Cb + size_t(row_base + sg_row + 16) * p.ldc + (col_base + sg_col + 24), p.ldc);\n"
"        simdgroup_store(acc30, Cb + size_t(row_base + sg_row + 24) * p.ldc + (col_base + sg_col + 0),  p.ldc);\n"
"        simdgroup_store(acc31, Cb + size_t(row_base + sg_row + 24) * p.ldc + (col_base + sg_col + 8),  p.ldc);\n"
"        simdgroup_store(acc32, Cb + size_t(row_base + sg_row + 24) * p.ldc + (col_base + sg_col + 16), p.ldc);\n"
"        simdgroup_store(acc33, Cb + size_t(row_base + sg_row + 24) * p.ldc + (col_base + sg_col + 24), p.ldc);\n"
"    } else {\n"
"        threadgroup float *Cs = smem;\n"
"        simdgroup_store(acc00, Cs + (sg_row + 0)  * BN + (sg_col + 0),  BN);\n"
"        simdgroup_store(acc01, Cs + (sg_row + 0)  * BN + (sg_col + 8),  BN);\n"
"        simdgroup_store(acc02, Cs + (sg_row + 0)  * BN + (sg_col + 16), BN);\n"
"        simdgroup_store(acc03, Cs + (sg_row + 0)  * BN + (sg_col + 24), BN);\n"
"        simdgroup_store(acc10, Cs + (sg_row + 8)  * BN + (sg_col + 0),  BN);\n"
"        simdgroup_store(acc11, Cs + (sg_row + 8)  * BN + (sg_col + 8),  BN);\n"
"        simdgroup_store(acc12, Cs + (sg_row + 8)  * BN + (sg_col + 16), BN);\n"
"        simdgroup_store(acc13, Cs + (sg_row + 8)  * BN + (sg_col + 24), BN);\n"
"        simdgroup_store(acc20, Cs + (sg_row + 16) * BN + (sg_col + 0),  BN);\n"
"        simdgroup_store(acc21, Cs + (sg_row + 16) * BN + (sg_col + 8),  BN);\n"
"        simdgroup_store(acc22, Cs + (sg_row + 16) * BN + (sg_col + 16), BN);\n"
"        simdgroup_store(acc23, Cs + (sg_row + 16) * BN + (sg_col + 24), BN);\n"
"        simdgroup_store(acc30, Cs + (sg_row + 24) * BN + (sg_col + 0),  BN);\n"
"        simdgroup_store(acc31, Cs + (sg_row + 24) * BN + (sg_col + 8),  BN);\n"
"        simdgroup_store(acc32, Cs + (sg_row + 24) * BN + (sg_col + 16), BN);\n"
"        simdgroup_store(acc33, Cs + (sg_row + 24) * BN + (sg_col + 24), BN);\n"
"        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"        for (int idx = int(tid); idx < BM * BN; idx += 128) {\n"
"            int lr = idx / BN;\n"
"            int lc = idx % BN;\n"
"            int gr = row_base + lr;\n"
"            int gc = col_base + lc;\n"
"            if (gr < p.m && gc < p.n) {\n"
"                size_t co = size_t(gr) * p.ldc + gc;\n"
"                float prev = (p.beta == 0.0f) ? 0.0f : p.beta * Cb[co];\n"
"                Cb[co] = p.alpha * Cs[idx] + prev;\n"
"            }\n"
"        }\n"
"    }\n"
"}\n"
"\n"
"/* Register-resident 64x64 FP32 simdgroup_float8x8 kernel (4 simdgroups = 128 threads,\n"
"   zero threadgroup memory -> peak occupancy on Apple Silicon). Used for aligned dense GEMM. */\n"
"kernel void gemm_f32_sg128x64(\n"
"    device const float *A [[buffer(0)]],\n"
"    device const float *B [[buffer(1)]],\n"
"    device float *C [[buffer(2)]],\n"
"    constant GemmParams &p [[buffer(3)]],\n"
"    uint3 tgid [[threadgroup_position_in_grid]],\n"
"    uint sgid [[simdgroup_index_in_threadgroup]])\n"
"{\n"
"    int r0 = int(tgid.y) * 64 + int(sgid / 2u) * 32;\n"
"    int c0 = int(tgid.x) * 64 + int(sgid % 2u) * 32;\n"
"    simdgroup_float8x8 acc00 = make_filled_simdgroup_matrix<float, 8, 8>(0.0f);\n"
"    simdgroup_float8x8 acc01 = acc00, acc02 = acc00, acc03 = acc00;\n"
"    simdgroup_float8x8 acc10 = acc00, acc11 = acc00, acc12 = acc00, acc13 = acc00;\n"
"    simdgroup_float8x8 acc20 = acc00, acc21 = acc00, acc22 = acc00, acc23 = acc00;\n"
"    simdgroup_float8x8 acc30 = acc00, acc31 = acc00, acc32 = acc00, acc33 = acc00;\n"
"    for (int kk = 0; kk < p.k; kk += 8) {\n"
"        simdgroup_float8x8 a0, a1, a2, a3, b0, b1, b2, b3;\n"
"        simdgroup_load(a0, A + size_t(r0 + 0)  * p.lda + kk, p.lda);\n"
"        simdgroup_load(a1, A + size_t(r0 + 8)  * p.lda + kk, p.lda);\n"
"        simdgroup_load(a2, A + size_t(r0 + 16) * p.lda + kk, p.lda);\n"
"        simdgroup_load(a3, A + size_t(r0 + 24) * p.lda + kk, p.lda);\n"
"        simdgroup_load(b0, B + size_t(kk) * p.ldb + (c0 + 0),  p.ldb);\n"
"        simdgroup_load(b1, B + size_t(kk) * p.ldb + (c0 + 8),  p.ldb);\n"
"        simdgroup_load(b2, B + size_t(kk) * p.ldb + (c0 + 16), p.ldb);\n"
"        simdgroup_load(b3, B + size_t(kk) * p.ldb + (c0 + 24), p.ldb);\n"
"        simdgroup_multiply_accumulate(acc00, a0, b0, acc00); simdgroup_multiply_accumulate(acc01, a0, b1, acc01);\n"
"        simdgroup_multiply_accumulate(acc02, a0, b2, acc02); simdgroup_multiply_accumulate(acc03, a0, b3, acc03);\n"
"        simdgroup_multiply_accumulate(acc10, a1, b0, acc10); simdgroup_multiply_accumulate(acc11, a1, b1, acc11);\n"
"        simdgroup_multiply_accumulate(acc12, a1, b2, acc12); simdgroup_multiply_accumulate(acc13, a1, b3, acc13);\n"
"        simdgroup_multiply_accumulate(acc20, a2, b0, acc20); simdgroup_multiply_accumulate(acc21, a2, b1, acc21);\n"
"        simdgroup_multiply_accumulate(acc22, a2, b2, acc22); simdgroup_multiply_accumulate(acc23, a2, b3, acc23);\n"
"        simdgroup_multiply_accumulate(acc30, a3, b0, acc30); simdgroup_multiply_accumulate(acc31, a3, b1, acc31);\n"
"        simdgroup_multiply_accumulate(acc32, a3, b2, acc32); simdgroup_multiply_accumulate(acc33, a3, b3, acc33);\n"
"    }\n"
"    simdgroup_store(acc00, C + size_t(r0 + 0)  * p.ldc + (c0 + 0),  p.ldc);\n"
"    simdgroup_store(acc01, C + size_t(r0 + 0)  * p.ldc + (c0 + 8),  p.ldc);\n"
"    simdgroup_store(acc02, C + size_t(r0 + 0)  * p.ldc + (c0 + 16), p.ldc);\n"
"    simdgroup_store(acc03, C + size_t(r0 + 0)  * p.ldc + (c0 + 24), p.ldc);\n"
"    simdgroup_store(acc10, C + size_t(r0 + 8)  * p.ldc + (c0 + 0),  p.ldc);\n"
"    simdgroup_store(acc11, C + size_t(r0 + 8)  * p.ldc + (c0 + 8),  p.ldc);\n"
"    simdgroup_store(acc12, C + size_t(r0 + 8)  * p.ldc + (c0 + 16), p.ldc);\n"
"    simdgroup_store(acc13, C + size_t(r0 + 8)  * p.ldc + (c0 + 24), p.ldc);\n"
"    simdgroup_store(acc20, C + size_t(r0 + 16) * p.ldc + (c0 + 0),  p.ldc);\n"
"    simdgroup_store(acc21, C + size_t(r0 + 16) * p.ldc + (c0 + 8),  p.ldc);\n"
"    simdgroup_store(acc22, C + size_t(r0 + 16) * p.ldc + (c0 + 16), p.ldc);\n"
"    simdgroup_store(acc23, C + size_t(r0 + 16) * p.ldc + (c0 + 24), p.ldc);\n"
"    simdgroup_store(acc30, C + size_t(r0 + 24) * p.ldc + (c0 + 0),  p.ldc);\n"
"    simdgroup_store(acc31, C + size_t(r0 + 24) * p.ldc + (c0 + 8),  p.ldc);\n"
"    simdgroup_store(acc32, C + size_t(r0 + 24) * p.ldc + (c0 + 16), p.ldc);\n"
"    simdgroup_store(acc33, C + size_t(r0 + 24) * p.ldc + (c0 + 24), p.ldc);\n"
"}\n"
"\n"
"struct StencilParams { int h, w, stride_y, mode; };\n"
"kernel void stencil3x3_f32(\n"
"    device const float *src [[buffer(0)]],\n"
"    device float *dst [[buffer(1)]],\n"
"    device const float *k [[buffer(2)]],\n"
"    constant StencilParams &p [[buffer(3)]],\n"
"    uint2 gid [[thread_position_in_grid]])\n"
"{\n"
"    int x = int(gid.x), y = int(gid.y);\n"
"    if (x >= p.w || y >= p.h) return;\n"
"    float sum = 0.0f;\n"
"    for (int ky = 0; ky < 3; ky++) {\n"
"        int sy = y + ky - 1;\n"
"        if (sy < 0 || sy >= p.h) {\n"
"            if (p.mode == 0) continue;\n"
"            sy = clamp(sy, 0, p.h - 1);\n"
"        }\n"
"        for (int kx = 0; kx < 3; kx++) {\n"
"            int sx = x + kx - 1;\n"
"            if (sx < 0 || sx >= p.w) {\n"
"                if (p.mode == 0) continue;\n"
"                sx = clamp(sx, 0, p.w - 1);\n"
"            }\n"
"            sum += src[size_t(sy) * p.stride_y + sx] * k[ky * 3 + kx];\n"
"        }\n"
"    }\n"
"    dst[size_t(y) * p.w + x] = sum;\n"
"}\n"
"\n"
"struct ConvParams { int n, cin, h_in, w_in, cout, kh, kw, h_out, w_out, sh, sw, ph, pw, dh, dw; };\n"
"kernel void conv2d_nchw_f32(\n"
"    device const float *in [[buffer(0)]],\n"
"    device const float *w [[buffer(1)]],\n"
"    device const float *bias [[buffer(2)]],\n"
"    device float *out [[buffer(3)]],\n"
"    constant ConvParams &p [[buffer(4)]],\n"
"    uint3 gid [[thread_position_in_grid]])\n"
"{\n"
"    int ow = int(gid.x), oh = int(gid.y), bc = int(gid.z);\n"
"    if (ow >= p.w_out || oh >= p.h_out || bc >= p.n * p.cout) return;\n"
"    int bi = bc / p.cout;\n"
"    int co = bc % p.cout;\n"
"    float sum = bias[co];\n"
"    for (int ci = 0; ci < p.cin; ci++) {\n"
"        for (int ry = 0; ry < p.kh; ry++) {\n"
"            int iy = oh * p.sh + ry * p.dh - p.ph;\n"
"            if (iy < 0 || iy >= p.h_in) continue;\n"
"            for (int rx = 0; rx < p.kw; rx++) {\n"
"                int ix = ow * p.sw + rx * p.dw - p.pw;\n"
"                if (ix < 0 || ix >= p.w_in) continue;\n"
"                size_t io = ((size_t(bi) * p.cin + ci) * p.h_in + iy) * p.w_in + ix;\n"
"                size_t wo = ((size_t(co) * p.cin + ci) * p.kh + ry) * p.kw + rx;\n"
"                sum += in[io] * w[wo];\n"
"            }\n"
"        }\n"
"    }\n"
"    out[((size_t(bi) * p.cout + co) * p.h_out + oh) * p.w_out + ow] = sum;\n"
"}\n"
"\n"
"struct ElemParams { uint n; float scale, bias; };\n"
"kernel void fused_affine_silu_f32(\n"
"    device const float *x [[buffer(0)]],\n"
"    device float *y [[buffer(1)]],\n"
"    constant ElemParams &p [[buffer(2)]],\n"
"    uint gid [[thread_position_in_grid]])\n"
"{\n"
"    if (gid >= p.n) return;\n"
"    float z = x[gid] * p.scale + p.bias;\n"
"    float sig = (z >= 0.0f) ? (1.0f / (1.0f + exp(-z))) : (exp(z) / (1.0f + exp(z)));\n"
"    y[gid] = z * sig;\n"
"}\n"
"\n"
"kernel void spmv_csr_f32(\n"
"    device const uint *row_ptr [[buffer(0)]],\n"
"    device const uint *col_idx [[buffer(1)]],\n"
"    device const float *vals [[buffer(2)]],\n"
"    device const float *x [[buffer(3)]],\n"
"    device float *y [[buffer(4)]],\n"
"    constant uint &rows [[buffer(5)]],\n"
"    uint gid [[thread_position_in_grid]])\n"
"{\n"
"    if (gid >= rows) return;\n"
"    float sum = 0.0f;\n"
"    for (uint p = row_ptr[gid]; p < row_ptr[gid + 1]; p++) {\n"
"        sum += vals[p] * x[col_idx[p]];\n"
"    }\n"
"    y[gid] = sum;\n"
"}\n"
"\n"
"kernel void reduce_sum_f32(\n"
"    device const float *x [[buffer(0)]],\n"
"    device float *partials [[buffer(1)]],\n"
"    constant uint &n [[buffer(2)]],\n"
"    uint tid [[thread_index_in_threadgroup]],\n"
"    uint tgid [[threadgroup_position_in_grid]])\n"
"{\n"
"    threadgroup float sh[256];\n"
"    uint i = tgid * 512 + tid;\n"
"    float v = (i < n ? x[i] : 0.0f) + (i + 256 < n ? x[i + 256] : 0.0f);\n"
"    sh[tid] = v;\n"
"    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"    for (uint s = 128; s > 0; s >>= 1) {\n"
"        if (tid < s) sh[tid] += sh[tid + s];\n"
"        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
"    }\n"
"    if (tid == 0) partials[tgid] = sh[0];\n"
"}\n";

typedef struct {
    int m, n, k;
    int lda, ldb, ldc;
    int trans_a, trans_b;
    float alpha, beta;
    uint32_t stride_ba, stride_bb, stride_bc;
} GemmParams;

typedef struct { int h, w, stride_y, mode; } StencilParams;
typedef struct { int n, cin, h_in, w_in, cout, kh, kw, h_out, w_out, sh, sw, ph, pw, dh, dw; } ConvParams;
typedef struct { uint32_t n; float scale, bias; } ElemParams;

static id<MTLComputePipelineState> make_pso(id<MTLDevice> dev, id<MTLLibrary> lib, NSString *name) {
    NSError *err = nil;
    id<MTLFunction> fn = [lib newFunctionWithName:name];
    if (!fn) {
        fprintf(stderr, "missing Metal function %s\n", [name UTF8String]);
        exit(2);
    }
    id<MTLComputePipelineState> pso = [dev newComputePipelineStateWithFunction:fn error:&err];
    if (!pso || err) {
        fprintf(stderr, "failed PSO %s: %s\n", [name UTF8String], [[err localizedDescription] UTF8String]);
        exit(2);
    }
    return pso;
}

static void print_err_json(const char *key, ErrStats e) {
    printf("\"%s\":{\"max_abs\":%.9g,\"max_rel\":%.9g,\"l2_rel\":%.9g,\"rmse\":%.9g,\"non_finite\":%zu}",
           key, e.max_abs, e.max_rel, e.l2_rel, e.rmse, e.non_finite);
}

int main(int argc, char **argv) {
    @autoreleasepool {
        const char *force_route = NULL;
        const char *force_prec = "f32";
        int disable_mps = 0;
        int disable_metal = 0;
        const char *dump_path = NULL;
        for (int i = 1; i < argc; i++) {
            if (strcmp(argv[i], "--force-route") == 0 && i + 1 < argc) force_route = argv[++i];
            else if (strcmp(argv[i], "--precision") == 0 && i + 1 < argc) force_prec = argv[++i];
            else if (strcmp(argv[i], "--disable-mps") == 0) disable_mps = 1;
            else if (strcmp(argv[i], "--disable-metal") == 0) disable_metal = 1;
            else if (strcmp(argv[i], "--dump-holdout") == 0 && i + 1 < argc) dump_path = argv[++i];
        }

        id<MTLDevice> dev = disable_metal ? nil : MTLCreateSystemDefaultDevice();
        int has_metal = (dev != nil);
        int has_mps = (dev != nil) && !disable_mps && MPSSupportsMTLDevice(dev);

        /* Explicit route enforcement negative controls: zero silent fallback! */
        if (force_route) {
            if (strcmp(force_route, "vendor_mps") == 0) {
                if (!has_mps) {
                    fprintf(stderr, "E_ROUTE_UNAVAILABLE: vendor_mps requested but unavailable\n");
                    return 11;
                }
                if (strcmp(force_prec, "f64") == 0) {
                    fprintf(stderr, "E_INVALID_PRECISION: vendor_mps lacks native f64\n");
                    return 12;
                }
            } else if (strcmp(force_route, "gpu_metal") == 0) {
                if (!has_metal) {
                    fprintf(stderr, "E_ROUTE_UNAVAILABLE: gpu_metal requested but unavailable\n");
                    return 11;
                }
                if (strcmp(force_prec, "f64") == 0) {
                    fprintf(stderr, "E_INVALID_PRECISION: gpu_metal lacks native f64\n");
                    return 12;
                }
            }
        }
        if (!has_metal) {
            fprintf(stderr, "E_ROUTE_UNAVAILABLE: no Metal device on host\n");
            return 10;
        }

        NSError *err = nil;
        MTLCompileOptions *opts = [[MTLCompileOptions alloc] init];
        opts.mathMode = MTLMathModeSafe;
        id<MTLLibrary> lib = [dev newLibraryWithSource:kMetalSource options:opts error:&err];
        if (!lib || err) {
            fprintf(stderr, "Metal compile error: %s\n", [[err localizedDescription] UTF8String]);
            return 2;
        }
        id<MTLCommandQueue> queue = [dev newCommandQueue];
        id<MTLComputePipelineState> pso_peak = make_pso(dev, lib, @"peak_fma_f32");
        id<MTLComputePipelineState> pso_sg = make_pso(dev, lib, @"gemm_f32_simdgroup");
        id<MTLComputePipelineState> pso_sg128 = make_pso(dev, lib, @"gemm_f32_sg128x64");
        id<MTLComputePipelineState> pso_stencil = make_pso(dev, lib, @"stencil3x3_f32");
        id<MTLComputePipelineState> pso_conv = make_pso(dev, lib, @"conv2d_nchw_f32");
        id<MTLComputePipelineState> pso_elem = make_pso(dev, lib, @"fused_affine_silu_f32");
        id<MTLComputePipelineState> pso_spmv = make_pso(dev, lib, @"spmv_csr_f32");
        id<MTLComputePipelineState> pso_red = make_pso(dev, lib, @"reduce_sum_f32");

        /* 1. Measure real Metal 4 FP32 FMA peak (register-resident, warmed to steady boost). */
        const uint32_t peak_threads = 262144;
        const uint32_t peak_iters = 8192;
        id<MTLBuffer> peak_out = [dev newBufferWithLength:(size_t)peak_threads * 4 options:MTLResourceStorageModeShared];
        double peak_samples[5];
        for (int r = 0; r < 8; r++) {
            id<MTLCommandBuffer> cb = [queue commandBuffer];
            id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
            [enc setComputePipelineState:pso_peak];
            [enc setBuffer:peak_out offset:0 atIndex:0];
            [enc setBytes:&peak_iters length:sizeof(peak_iters) atIndex:1];
            [enc dispatchThreads:MTLSizeMake(peak_threads, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
            [enc endEncoding];
            [cb commit];
            [cb waitUntilCompleted];
            if (r >= 3) peak_samples[r - 3] = ([cb GPUEndTime] - [cb GPUStartTime]) * 1000.0;
        }
        double peak_ms = peak_samples[0];
        for (int r = 1; r < 5; r++) if (peak_samples[r] < peak_ms) peak_ms = peak_samples[r];
        double peak_flops = (double)peak_threads * (double)peak_iters * 16.0 * 2.0;
        double peak_tflops = (peak_flops / (peak_ms / 1000.0)) / 1.0e12;

        printf("{\n");
        printf("  \"device\": \"%s\",\n", [[dev name] UTF8String]);
        printf("  \"unified_memory\": %s,\n", [dev hasUnifiedMemory] ? "true" : "false");
        printf("  \"recommended_working_set_bytes\": %llu,\n", (unsigned long long)[dev recommendedMaxWorkingSetSize]);
        printf("  \"measured_metal_fp32_fma_peak_tflops\": %.4f,\n", peak_tflops);
        printf("  \"measured_metal_fp32_fma_peak_ms\": %.4f,\n", peak_ms);

        /* 2. Dense FP32 GEMM scaling sweep (512, 1024, 2048, 4096) + odd 2047x2053x2039. */
        printf("  \"gemm_sweep\": [\n");
        int sizes[][3] = {
            {512, 512, 512},
            {1024, 1024, 1024},
            {2048, 2048, 2048},
            {4096, 4096, 4096},
            {2047, 2053, 2039},
        };
        int n_sizes = 5;
        for (int s = 0; s < n_sizes; s++) {
            int M = sizes[s][0], N = sizes[s][1], K = sizes[s][2];
            size_t na = (size_t)M * K, nb = (size_t)K * N, nc = (size_t)M * N;
            float *ha = (float *)malloc(na * 4);
            float *hb = (float *)malloc(nb * 4);
            float *hc_acc = (float *)calloc(nc, 4);
            float *hc_simd = (float *)calloc(nc, 4);
            float *hc_mtl = (float *)calloc(nc, 4);
            float *hc_mps = (float *)calloc(nc, 4);
            double *da = (double *)malloc(na * 8);
            double *db = (double *)malloc(nb * 8);
            double *dref = (double *)calloc(nc, 8);
            for (size_t i = 0; i < na; i++) { ha[i] = rand_f32() * 0.5f; da[i] = (double)ha[i]; }
            for (size_t i = 0; i < nb; i++) { hb[i] = rand_f32() * 0.5f; db[i] = (double)hb[i]; }
            double flops = 2.0 * (double)M * (double)N * (double)K;

            /* FP64 reference via Accelerate cblas_dgemm (for M<=2048 check all, for 4096 sample row check or full!). */
            cblas_dgemm(CblasRowMajor, CblasNoTrans, CblasNoTrans, M, N, K, 1.0, da, K, db, N, 0.0, dref, N);
            free(da); free(db);

            /* Vendor CPU: Accelerate cblas_sgemm */
            double t_acc[5];
            int reps = (M >= 2048) ? 3 : 5;
            cblas_sgemm(CblasRowMajor, CblasNoTrans, CblasNoTrans, M, N, K, 1.0f, ha, K, hb, N, 0.0f, hc_acc, N);
            for (int r = 0; r < reps; r++) {
                double t0 = now_ms();
                cblas_sgemm(CblasRowMajor, CblasNoTrans, CblasNoTrans, M, N, K, 1.0f, ha, K, hb, N, 0.0f, hc_acc, N);
                t_acc[r] = now_ms() - t0;
            }
            double acc_ms = median_of(t_acc, reps);
            ErrStats err_acc = compare_f32_vs_f64(hc_acc, dref, nc);

            /* Custom NEON SIMD CPU (skip 4096 to keep runtime short; measure up to 2048). */
            double simd_ms = -1.0;
            ErrStats err_simd = {0};
            if (M <= 1024) {
                double t_s[3];
                simd_gemm_f32(M, N, K, 1.0f, ha, K, 0, hb, N, 0, 0.0f, hc_simd, N);
                for (int r = 0; r < 3; r++) {
                    double t0 = now_ms();
                    simd_gemm_f32(M, N, K, 1.0f, ha, K, 0, hb, N, 0, 0.0f, hc_simd, N);
                    t_s[r] = now_ms() - t0;
                }
                simd_ms = median_of(t_s, 3);
                err_simd = compare_f32_vs_f64(hc_simd, dref, nc);
            }

            /* Custom Metal 4 simdgroup GEMM (cold upload + warm resident). */
            id<MTLBuffer> ba = [dev newBufferWithBytes:ha length:na * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bb = [dev newBufferWithBytes:hb length:nb * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bc = [dev newBufferWithLength:nc * 4 options:MTLResourceStorageModeShared];
            GemmParams gp = { M, N, K, K, N, N, 0, 0, 1.0f, 0.0f, 0, 0, 0 };
            int use_fast64 = (M % 64 == 0 && N % 64 == 0 && K % 8 == 0);
            id<MTLComputePipelineState> pso = use_fast64 ? pso_sg128 : pso_sg;
            MTLSize tg = MTLSizeMake(128, 1, 1);
            MTLSize grid = MTLSizeMake((NSUInteger)((N + 63) / 64), (NSUInteger)((M + 63) / 64), 1);

            /* Warmup */
            {
                id<MTLCommandBuffer> cb = [queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                [enc setComputePipelineState:pso];
                [enc setBuffer:ba offset:0 atIndex:0];
                [enc setBuffer:bb offset:0 atIndex:1];
                [enc setBuffer:bc offset:0 atIndex:2];
                [enc setBytes:&gp length:sizeof(gp) atIndex:3];
                [enc dispatchThreadgroups:grid threadsPerThreadgroup:tg];
                [enc endEncoding];
                [cb commit];
                [cb waitUntilCompleted];
            }
            double t_mtl_gpu[5], t_mtl_wall[5];
            for (int r = 0; r < 5; r++) {
                double t0 = now_ms();
                id<MTLCommandBuffer> cb = [queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                [enc setComputePipelineState:pso];
                [enc setBuffer:ba offset:0 atIndex:0];
                [enc setBuffer:bb offset:0 atIndex:1];
                [enc setBuffer:bc offset:0 atIndex:2];
                [enc setBytes:&gp length:sizeof(gp) atIndex:3];
                [enc dispatchThreadgroups:grid threadsPerThreadgroup:tg];
                [enc endEncoding];
                [cb commit];
                [cb waitUntilCompleted];
                t_mtl_wall[r] = now_ms() - t0;
                t_mtl_gpu[r] = ([cb GPUEndTime] - [cb GPUStartTime]) * 1000.0;
            }
            memcpy(hc_mtl, [bc contents], nc * 4);
            double mtl_gpu_ms = median_of(t_mtl_gpu, 5);
            double mtl_wall_ms = median_of(t_mtl_wall, 5);
            ErrStats err_mtl = compare_f32_vs_f64(hc_mtl, dref, nc);

            /* Vendor GPU: MPSMatrixMultiplication */
            double mps_gpu_ms = -1.0, mps_wall_ms = -1.0;
            ErrStats err_mps = {0};
            if (has_mps) {
                id<MTLBuffer> bcm = [dev newBufferWithLength:nc * 4 options:MTLResourceStorageModeShared];
                MPSMatrixDescriptor *da_d = [MPSMatrixDescriptor matrixDescriptorWithRows:(NSUInteger)M columns:(NSUInteger)K rowBytes:(NSUInteger)K * 4 dataType:MPSDataTypeFloat32];
                MPSMatrixDescriptor *db_d = [MPSMatrixDescriptor matrixDescriptorWithRows:(NSUInteger)K columns:(NSUInteger)N rowBytes:(NSUInteger)N * 4 dataType:MPSDataTypeFloat32];
                MPSMatrixDescriptor *dc_d = [MPSMatrixDescriptor matrixDescriptorWithRows:(NSUInteger)M columns:(NSUInteger)N rowBytes:(NSUInteger)N * 4 dataType:MPSDataTypeFloat32];
                MPSMatrix *ma = [[MPSMatrix alloc] initWithBuffer:ba descriptor:da_d];
                MPSMatrix *mb = [[MPSMatrix alloc] initWithBuffer:bb descriptor:db_d];
                MPSMatrix *mc = [[MPSMatrix alloc] initWithBuffer:bcm descriptor:dc_d];
                MPSMatrixMultiplication *mm = [[MPSMatrixMultiplication alloc] initWithDevice:dev transposeLeft:NO transposeRight:NO resultRows:(NSUInteger)M resultColumns:(NSUInteger)N interiorColumns:(NSUInteger)K alpha:1.0 beta:0.0];
                {
                    id<MTLCommandBuffer> cb = [queue commandBuffer];
                    [mm encodeToCommandBuffer:cb leftMatrix:ma rightMatrix:mb resultMatrix:mc];
                    [cb commit];
                    [cb waitUntilCompleted];
                }
                double t_mg[5], t_mw[5];
                for (int r = 0; r < 5; r++) {
                    double t0 = now_ms();
                    id<MTLCommandBuffer> cb = [queue commandBuffer];
                    [mm encodeToCommandBuffer:cb leftMatrix:ma rightMatrix:mb resultMatrix:mc];
                    [cb commit];
                    [cb waitUntilCompleted];
                    t_mw[r] = now_ms() - t0;
                    t_mg[r] = ([cb GPUEndTime] - [cb GPUStartTime]) * 1000.0;
                }
                memcpy(hc_mps, [bcm contents], nc * 4);
                mps_gpu_ms = median_of(t_mg, 5);
                mps_wall_ms = median_of(t_mw, 5);
                err_mps = compare_f32_vs_f64(hc_mps, dref, nc);
            }

            double acc_tf = (flops / (acc_ms / 1000.0)) / 1.0e12;
            double mtl_tf = (flops / (mtl_gpu_ms / 1000.0)) / 1.0e12;
            double mps_tf = (mps_gpu_ms > 0.0) ? ((flops / (mps_gpu_ms / 1000.0)) / 1.0e12) : 0.0;
            size_t logical_in = (na + nb) * 4, logical_out = nc * 4;

            printf("    {\"shape\":[%d,%d,%d],\"kernel\":\"%s\",\"flops\":%.0f,"
                   "\"movement\":{\"cold_upload_bytes\":%zu,\"cold_readback_bytes\":%zu,\"warm_upload_bytes\":0,\"warm_readback_bytes\":0,\"resident_bytes\":%zu},"
                   "\"routes\":{"
                   "\"vendor_accelerate\":{\"ms\":%.4f,\"tflops\":%.4f},",
                   M, N, K, use_fast64 ? "gemm_f32_sg64_reg" : "gemm_f32_simdgroup", flops,
                   logical_in, logical_out, logical_in + logical_out,
                   acc_ms, acc_tf);
            if (simd_ms > 0.0) {
                printf("\"simd_neon\":{\"ms\":%.4f,\"tflops\":%.4f},", simd_ms, (flops / (simd_ms / 1000.0)) / 1.0e12);
            }
            printf("\"gpu_metal\":{\"gpu_ms\":%.4f,\"wall_ms\":%.4f,\"tflops\":%.4f,\"pct_of_fma_peak\":%.2f},"
                   "\"vendor_mps\":{\"gpu_ms\":%.4f,\"wall_ms\":%.4f,\"tflops\":%.4f,\"pct_of_fma_peak\":%.2f}},"
                   "\"errors\":{",
                   mtl_gpu_ms, mtl_wall_ms, mtl_tf, (mtl_tf / peak_tflops) * 100.0,
                   mps_gpu_ms, mps_wall_ms, mps_tf, (mps_tf / peak_tflops) * 100.0);
            print_err_json("vendor_accelerate", err_acc);
            if (simd_ms > 0.0) { printf(","); print_err_json("simd_neon", err_simd); }
            printf(","); print_err_json("gpu_metal", err_mtl);
            printf(","); print_err_json("vendor_mps", err_mps);
            printf("}}%s\n", (s + 1 < n_sizes) ? "," : "");

            free(ha); free(hb); free(hc_acc); free(hc_simd); free(hc_mtl); free(hc_mps); free(dref);
        }
        printf("  ],\n");

        /* 3. Holdout transposed, sliced (lda > K, ldb > N), odd shapes, and batched BMM. */
        printf("  \"holdout_gemm_bmm\": [\n");
        struct { int batch, m, n, k, ta, tb, pad_a, pad_b; float alpha, beta; const char *name; } holdouts[] = {
            {1, 1, 1, 1, 0, 0, 0, 0, 1.0f, 0.0f, "tiny_1x1x1"},
            {1, 17, 31, 29, 0, 0, 3, 5, 1.5f, 0.25f, "odd_sliced_NN"},
            {1, 37, 41, 53, 1, 0, 4, 2, -0.75f, 0.5f, "odd_sliced_TN"},
            {1, 65, 63, 129, 0, 1, 5, 7, 1.25f, -0.5f, "odd_sliced_NT"},
            {1, 127, 131, 97, 1, 1, 3, 3, 0.5f, 1.0f, "odd_sliced_TT"},
            {3, 19, 23, 17, 0, 1, 2, 4, 1.0f, 0.0f, "bmm_odd_NT_b3"},
        };
        FILE *dump = dump_path ? fopen(dump_path, "w") : NULL;
        if (dump) fprintf(dump, "{\n  \"cases\": [\n");
        int n_hold = 6;
        for (int h = 0; h < n_hold; h++) {
            int B = holdouts[h].batch, M = holdouts[h].m, N = holdouts[h].n, K = holdouts[h].k;
            int ta = holdouts[h].ta, tb = holdouts[h].tb;
            int rows_a = ta ? K : M, cols_a = ta ? M : K;
            int rows_b = tb ? N : K, cols_b = tb ? K : N;
            int lda = cols_a + holdouts[h].pad_a;
            int ldb = cols_b + holdouts[h].pad_b;
            size_t sba = (size_t)rows_a * lda, sbb = (size_t)rows_b * ldb, sbc = (size_t)M * N;
            float *ha = (float *)calloc((size_t)B * sba, 4);
            float *hb = (float *)calloc((size_t)B * sbb, 4);
            float *hc_init = (float *)calloc((size_t)B * sbc, 4);
            float *hc_sc = (float *)calloc((size_t)B * sbc, 4);
            float *hc_mtl = (float *)calloc((size_t)B * sbc, 4);
            double *dref = (double *)calloc((size_t)B * sbc, 8);
            for (int bi = 0; bi < B; bi++) {
                for (int r = 0; r < rows_a; r++)
                    for (int c = 0; c < cols_a; c++) ha[(size_t)bi * sba + (size_t)r * lda + c] = rand_f32() * 0.5f;
                for (int r = 0; r < rows_b; r++)
                    for (int c = 0; c < cols_b; c++) hb[(size_t)bi * sbb + (size_t)r * ldb + c] = rand_f32() * 0.5f;
                for (size_t i = 0; i < sbc; i++) hc_init[(size_t)bi * sbc + i] = rand_f32() * 0.25f;
            }
            memcpy(hc_sc, hc_init, (size_t)B * sbc * 4);
            for (int bi = 0; bi < B; bi++) {
                double *da = (double *)malloc(sba * 8);
                double *db = (double *)malloc(sbb * 8);
                for (size_t i = 0; i < sba; i++) da[i] = (double)ha[(size_t)bi * sba + i];
                for (size_t i = 0; i < sbb; i++) db[i] = (double)hb[(size_t)bi * sbb + i];
                for (size_t i = 0; i < sbc; i++) dref[(size_t)bi * sbc + i] = (double)hc_init[(size_t)bi * sbc + i];
                scalar_gemm_f64(M, N, K, (double)holdouts[h].alpha, da, lda, ta, db, ldb, tb, (double)holdouts[h].beta, dref + (size_t)bi * sbc, N);
                free(da); free(db);
            }
            scalar_bmm_f32(B, M, N, K, holdouts[h].alpha, ha, sba, lda, ta, hb, sbb, ldb, tb, holdouts[h].beta, hc_sc, sbc, N);

            id<MTLBuffer> ba = [dev newBufferWithBytes:ha length:(size_t)B * sba * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bb = [dev newBufferWithBytes:hb length:(size_t)B * sbb * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bc = [dev newBufferWithBytes:hc_init length:(size_t)B * sbc * 4 options:MTLResourceStorageModeShared];
            GemmParams gp = { M, N, K, lda, ldb, N, ta, tb, holdouts[h].alpha, holdouts[h].beta, (uint32_t)sba, (uint32_t)sbb, (uint32_t)sbc };
            MTLSize grid = MTLSizeMake((NSUInteger)((N + 63) / 64), (NSUInteger)((M + 63) / 64), (NSUInteger)B);
            id<MTLCommandBuffer> cb = [queue commandBuffer];
            id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
            [enc setComputePipelineState:pso_sg];
            [enc setBuffer:ba offset:0 atIndex:0];
            [enc setBuffer:bb offset:0 atIndex:1];
            [enc setBuffer:bc offset:0 atIndex:2];
            [enc setBytes:&gp length:sizeof(gp) atIndex:3];
            [enc dispatchThreadgroups:grid threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
            [enc endEncoding];
            [cb commit];
            [cb waitUntilCompleted];
            memcpy(hc_mtl, [bc contents], (size_t)B * sbc * 4);
            ErrStats em = compare_f32_vs_f64(hc_mtl, dref, (size_t)B * sbc);
            ErrStats es = compare_f32_vs_f64(hc_sc, dref, (size_t)B * sbc);
            printf("    {\"name\":\"%s\",\"batch\":%d,\"shape\":[%d,%d,%d],\"trans_a\":%d,\"trans_b\":%d,\"lda\":%d,\"ldb\":%d,",
                   holdouts[h].name, B, M, N, K, ta, tb, lda, ldb);
            print_err_json("scalar_vs_f64", es); printf(",");
            print_err_json("gpu_metal_vs_f64", em);
            printf("}%s\n", (h + 1 < n_hold) ? "," : "");

            if (dump && h == 1) {
                /* Dump odd_sliced_NN for independent numpy.matmul cross-check */
                fprintf(dump, "    {\"name\":\"%s\",\"m\":%d,\"n\":%d,\"k\":%d,\"ta\":%d,\"tb\":%d,\"lda\":%d,\"ldb\":%d,\"alpha\":%.9g,\"beta\":%.9g,",
                        holdouts[h].name, M, N, K, ta, tb, lda, ldb, holdouts[h].alpha, holdouts[h].beta);
                fprintf(dump, "\"a\":[");
                for (size_t i = 0; i < sba; i++) fprintf(dump, "%.9g%s", ha[i], (i + 1 < sba) ? "," : "");
                fprintf(dump, "],\"b\":[");
                for (size_t i = 0; i < sbb; i++) fprintf(dump, "%.9g%s", hb[i], (i + 1 < sbb) ? "," : "");
                fprintf(dump, "],\"c0\":[");
                for (size_t i = 0; i < sbc; i++) fprintf(dump, "%.9g%s", hc_init[i], (i + 1 < sbc) ? "," : "");
                fprintf(dump, "],\"metal\":[");
                for (size_t i = 0; i < sbc; i++) fprintf(dump, "%.9g%s", hc_mtl[i], (i + 1 < sbc) ? "," : "");
                fprintf(dump, "]}\n");
            }
            free(ha); free(hb); free(hc_init); free(hc_sc); free(hc_mtl); free(dref);
        }
        if (dump) { fprintf(dump, "  ]\n}\n"); fclose(dump); }
        printf("  ],\n");

        /* 4. Representative images (stencil 3x3) + odd 1023x767. */
        printf("  \"images_stencil\": [\n");
        int imgs[][2] = { {512, 512}, {768, 432}, {1023, 767}, {1024, 1024} };
        float sk[9] = { 0.0625f, 0.125f, 0.0625f, 0.125f, 0.25f, 0.125f, 0.0625f, 0.125f, 0.0625f };
        for (int idx = 0; idx < 4; idx++) {
            int H = imgs[idx][0], W = imgs[idx][1];
            int sy = W + 3; /* intentional non-contiguous stride! */
            size_t sn = (size_t)H * sy, dn = (size_t)H * W;
            float *src = (float *)calloc(sn, 4);
            float *dst_sc = (float *)calloc(dn, 4);
            float *dst_si = (float *)calloc(dn, 4);
            float *dst_mt = (float *)calloc(dn, 4);
            for (int y = 0; y < H; y++)
                for (int x = 0; x < W; x++) src[(size_t)y * sy + x] = rand_f32();
            double t0 = now_ms();
            scalar_stencil3x3_f32(src, H, W, sy, sk, 1, dst_sc);
            double sc_ms = now_ms() - t0;
            t0 = now_ms();
            simd_stencil3x3_f32_clamp(src, H, W, sy, sk, dst_si);
            double si_ms = now_ms() - t0;

            id<MTLBuffer> bs = [dev newBufferWithBytes:src length:sn * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bd = [dev newBufferWithLength:dn * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bk = [dev newBufferWithBytes:sk length:sizeof(sk) options:MTLResourceStorageModeShared];
            StencilParams sp = { H, W, sy, 1 };
            double mt_gpu = 0.0;
            for (int r = 0; r < 2; r++) {
                id<MTLCommandBuffer> cb = [queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                [enc setComputePipelineState:pso_stencil];
                [enc setBuffer:bs offset:0 atIndex:0];
                [enc setBuffer:bd offset:0 atIndex:1];
                [enc setBuffer:bk offset:0 atIndex:2];
                [enc setBytes:&sp length:sizeof(sp) atIndex:3];
                [enc dispatchThreads:MTLSizeMake((NSUInteger)W, (NSUInteger)H, 1) threadsPerThreadgroup:MTLSizeMake(16, 16, 1)];
                [enc endEncoding];
                [cb commit];
                [cb waitUntilCompleted];
                mt_gpu = ([cb GPUEndTime] - [cb GPUStartTime]) * 1000.0;
            }
            memcpy(dst_mt, [bd contents], dn * 4);
            ErrStats es = compare_f32_vs_f32(dst_si, dst_sc, dn);
            ErrStats em = compare_f32_vs_f32(dst_mt, dst_sc, dn);
            printf("    {\"shape\":[%d,%d],\"stride_y\":%d,\"scalar_ms\":%.4f,\"simd_ms\":%.4f,\"gpu_metal_ms\":%.4f,\"upload_bytes\":%zu,\"readback_bytes\":%zu,",
                   H, W, sy, sc_ms, si_ms, mt_gpu, sn * 4 + sizeof(sk), dn * 4);
            print_err_json("simd_vs_scalar", es); printf(",");
            print_err_json("metal_vs_scalar", em);
            printf("}%s\n", (idx + 1 < 4) ? "," : "");
            free(src); free(dst_sc); free(dst_si); free(dst_mt);
        }
        printf("  ],\n");

        /* 5. NCHW Conv2D (odd 1x8x63x65, 16 out channels, 3x3, stride=1, pad=1, dilation=2) + Fused elem + SpMV + Reduction + DFT. */
        {
            ConvParams cp = { 1, 8, 63, 65, 16, 3, 3, 63, 65, 1, 1, 2, 2, 2, 2 };
            size_t nin = (size_t)cp.n * cp.cin * cp.h_in * cp.w_in;
            size_t nw = (size_t)cp.cout * cp.cin * cp.kh * cp.kw;
            size_t nout = (size_t)cp.n * cp.cout * cp.h_out * cp.w_out;
            float *hin = (float *)malloc(nin * 4), *hw = (float *)malloc(nw * 4), *hb = (float *)malloc((size_t)cp.cout * 4);
            float *ho_sc = (float *)malloc(nout * 4), *ho_mt = (float *)malloc(nout * 4);
            for (size_t i = 0; i < nin; i++) hin[i] = rand_f32() * 0.5f;
            for (size_t i = 0; i < nw; i++) hw[i] = rand_f32() * 0.5f;
            for (int i = 0; i < cp.cout; i++) hb[i] = rand_f32() * 0.1f;
            double t0 = now_ms();
            scalar_conv2d_nchw_f32(hin, cp.n, cp.cin, cp.h_in, cp.w_in, hw, cp.cout, cp.kh, cp.kw, hb, cp.sh, cp.sw, cp.ph, cp.pw, cp.dh, cp.dw, ho_sc, cp.h_out, cp.w_out);
            double conv_sc = now_ms() - t0;
            id<MTLBuffer> bi = [dev newBufferWithBytes:hin length:nin * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bw = [dev newBufferWithBytes:hw length:nw * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bb = [dev newBufferWithBytes:hb length:(size_t)cp.cout * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bo = [dev newBufferWithLength:nout * 4 options:MTLResourceStorageModeShared];
            id<MTLCommandBuffer> cb = [queue commandBuffer];
            id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
            [enc setComputePipelineState:pso_conv];
            [enc setBuffer:bi offset:0 atIndex:0];
            [enc setBuffer:bw offset:0 atIndex:1];
            [enc setBuffer:bb offset:0 atIndex:2];
            [enc setBuffer:bo offset:0 atIndex:3];
            [enc setBytes:&cp length:sizeof(cp) atIndex:4];
            [enc dispatchThreads:MTLSizeMake((NSUInteger)cp.w_out, (NSUInteger)cp.h_out, (NSUInteger)(cp.n * cp.cout)) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
            [enc endEncoding];
            [cb commit];
            [cb waitUntilCompleted];
            double conv_mt = ([cb GPUEndTime] - [cb GPUStartTime]) * 1000.0;
            memcpy(ho_mt, [bo contents], nout * 4);
            ErrStats ec = compare_f32_vs_f32(ho_mt, ho_sc, nout);
            printf("  \"conv2d_odd\": {\"shape\":[%d,%d,%d,%d],\"cout\":%d,\"dilation\":2,\"scalar_ms\":%.4f,\"gpu_metal_ms\":%.4f,",
                   cp.n, cp.cin, cp.h_in, cp.w_in, cp.cout, conv_sc, conv_mt);
            print_err_json("metal_vs_scalar", ec);
            printf("},\n");
            free(hin); free(hw); free(hb); free(ho_sc); free(ho_mt);
        }

        /* Fused affine + SiLU (4,194,307 odd prime count) */
        {
            const uint32_t N = 4194307;
            float *hx = (float *)malloc((size_t)N * 4);
            float *hy_sc = (float *)malloc((size_t)N * 4);
            float *hy_si = (float *)malloc((size_t)N * 4);
            float *hy_mt = (float *)malloc((size_t)N * 4);
            for (uint32_t i = 0; i < N; i++) hx[i] = rand_f32() * 3.0f;
            double t0 = now_ms();
            scalar_fused_affine_silu_f32(hx, N, 1.25f, -0.3f, hy_sc);
            double sc_ms = now_ms() - t0;
            t0 = now_ms();
            simd_fused_affine_silu_f32(hx, N, 1.25f, -0.3f, hy_si);
            double si_ms = now_ms() - t0;
            id<MTLBuffer> bx = [dev newBufferWithBytes:hx length:(size_t)N * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> by = [dev newBufferWithLength:(size_t)N * 4 options:MTLResourceStorageModeShared];
            ElemParams ep = { N, 1.25f, -0.3f };
            id<MTLCommandBuffer> cb = [queue commandBuffer];
            id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
            [enc setComputePipelineState:pso_elem];
            [enc setBuffer:bx offset:0 atIndex:0];
            [enc setBuffer:by offset:0 atIndex:1];
            [enc setBytes:&ep length:sizeof(ep) atIndex:2];
            [enc dispatchThreads:MTLSizeMake(N, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
            [enc endEncoding];
            [cb commit];
            [cb waitUntilCompleted];
            double mt_ms = ([cb GPUEndTime] - [cb GPUStartTime]) * 1000.0;
            memcpy(hy_mt, [by contents], (size_t)N * 4);
            ErrStats em = compare_f32_vs_f32(hy_mt, hy_sc, N);
            ErrStats es = compare_f32_vs_f32(hy_si, hy_sc, N);
            printf("  \"fused_affine_silu\": {\"n\":%u,\"scalar_ms\":%.4f,\"simd_ms\":%.4f,\"gpu_metal_ms\":%.4f,", N, sc_ms, si_ms, mt_ms);
            print_err_json("simd_vs_scalar", es); printf(",");
            print_err_json("metal_vs_scalar", em);
            printf("},\n");
            free(hx); free(hy_sc); free(hy_si); free(hy_mt);
        }

        /* Sparse CSR SpMV (10,007-row 1D Poisson SPD) + Tree Reduction (1,000,003 elems) + Odd DFT (127 vs vDSP) */
        {
            const uint32_t R = 10007;
            uint32_t nnz = R * 3 - 2;
            uint32_t *rp = (uint32_t *)malloc((R + 1) * 4);
            uint32_t *ci = (uint32_t *)malloc(nnz * 4);
            float *vals = (float *)malloc(nnz * 4);
            float *x = (float *)malloc(R * 4), *y_sc = (float *)malloc(R * 4), *y_mt = (float *)malloc(R * 4);
            uint32_t pos = 0;
            for (uint32_t r = 0; r < R; r++) {
                rp[r] = pos;
                if (r > 0) { ci[pos] = r - 1; vals[pos] = -1.0f; pos++; }
                ci[pos] = r; vals[pos] = 2.0f; pos++;
                if (r + 1 < R) { ci[pos] = r + 1; vals[pos] = -1.0f; pos++; }
                x[r] = rand_f32();
            }
            rp[R] = pos;
            scalar_spmv_csr_f32((int)R, rp, ci, vals, x, y_sc);
            id<MTLBuffer> brp = [dev newBufferWithBytes:rp length:(R + 1) * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bci = [dev newBufferWithBytes:ci length:nnz * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bv = [dev newBufferWithBytes:vals length:nnz * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bx = [dev newBufferWithBytes:x length:R * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> by = [dev newBufferWithLength:R * 4 options:MTLResourceStorageModeShared];
            id<MTLCommandBuffer> cb = [queue commandBuffer];
            id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
            [enc setComputePipelineState:pso_spmv];
            [enc setBuffer:brp offset:0 atIndex:0];
            [enc setBuffer:bci offset:0 atIndex:1];
            [enc setBuffer:bv offset:0 atIndex:2];
            [enc setBuffer:bx offset:0 atIndex:3];
            [enc setBuffer:by offset:0 atIndex:4];
            [enc setBytes:&R length:sizeof(R) atIndex:5];
            [enc dispatchThreads:MTLSizeMake(R, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
            [enc endEncoding];
            [cb commit];
            [cb waitUntilCompleted];
            double sp_ms = ([cb GPUEndTime] - [cb GPUStartTime]) * 1000.0;
            memcpy(y_mt, [by contents], R * 4);
            ErrStats esp = compare_f32_vs_f32(y_mt, y_sc, R);
            free(rp); free(ci); free(vals); free(x); free(y_sc); free(y_mt);

            /* Stable tree reduction over 1,000,003 elements */
            const uint32_t RN = 1000003;
            uint32_t groups = (RN + 511) / 512;
            float *rx = (float *)malloc((size_t)RN * 4);
            for (uint32_t i = 0; i < RN; i++) rx[i] = rand_f32() * 0.01f;
            double ref_sum = scalar_sum_neumaier_f64(rx, RN);
            id<MTLBuffer> brx = [dev newBufferWithBytes:rx length:(size_t)RN * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> bpart = [dev newBufferWithLength:(size_t)groups * 4 options:MTLResourceStorageModeShared];
            id<MTLCommandBuffer> cb2 = [queue commandBuffer];
            id<MTLComputeCommandEncoder> enc2 = [cb2 computeCommandEncoder];
            [enc2 setComputePipelineState:pso_red];
            [enc2 setBuffer:brx offset:0 atIndex:0];
            [enc2 setBuffer:bpart offset:0 atIndex:1];
            [enc2 setBytes:&RN length:sizeof(RN) atIndex:2];
            [enc2 dispatchThreadgroups:MTLSizeMake(groups, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
            [enc2 endEncoding];
            [cb2 commit];
            [cb2 waitUntilCompleted];
            double gpu_sum = scalar_sum_neumaier_f64((const float *)[bpart contents], groups);
            free(rx);

            /* 1024-pt DFT: scalar_dft_f64 vs Accelerate vDSP_DFT_zopD */
            const int FN = 1024;
            double *fr = (double *)malloc(FN * 8), *fi = (double *)calloc(FN, 8);
            double *or_s = (double *)malloc(FN * 8), *oi_s = (double *)malloc(FN * 8);
            double *or_v = (double *)malloc(FN * 8), *oi_v = (double *)malloc(FN * 8);
            for (int i = 0; i < FN; i++) fr[i] = (double)rand_f32();
            scalar_dft_f64(fr, fi, FN, 0, or_s, oi_s);
            vDSP_DFT_SetupD setup = vDSP_DFT_zop_CreateSetupD(NULL, (vDSP_Length)FN, vDSP_DFT_FORWARD);
            vDSP_DFT_ExecuteD(setup, fr, fi, or_v, oi_v);
            vDSP_DFT_DestroySetupD(setup);
            double dft_max = 0.0;
            for (int i = 0; i < FN; i++) {
                double d = hypot(or_s[i] - or_v[i], oi_s[i] - oi_v[i]);
                if (d > dft_max) dft_max = d;
            }
            free(fr); free(fi); free(or_s); free(oi_s); free(or_v); free(oi_v);

            printf("  \"spmv_csr\": {\"rows\":%u,\"nnz\":%u,\"gpu_metal_ms\":%.4f,", R, nnz, sp_ms);
            print_err_json("metal_vs_scalar", esp);
            printf("},\n");
            printf("  \"reduce_1m\": {\"n\":%u,\"groups\":%u,\"ref_sum\":%.9g,\"gpu_sum\":%.9g,\"abs_err\":%.9g,\"readback_bytes\":%u},\n",
                   RN, groups, ref_sum, gpu_sum, fabs(gpu_sum - ref_sum), groups * 4);
            printf("  \"dft_1024_vs_vdsp\": {\"n\":%d,\"max_abs_err\":%.9g},\n", FN, dft_max);
        }

        /* Wave 1E vendor rows: vDSP_imgfir (512x512), MPSImageConvolution (512x512), BNNS Conv2d (64x64x4). */
        {
            const int H = 512, W = 512;
            const float filt[9] = {
                0.0625f, 0.125f, 0.0625f,
                0.125f,  0.25f,  0.125f,
                0.0625f, 0.125f, 0.0625f
            };
            float *img = (float *)malloc((size_t)H * W * 4);
            float *ref = (float *)malloc((size_t)H * W * 4);
            float *vdsp_out = (float *)calloc((size_t)H * W, 4);
            float *mps_out = (float *)calloc((size_t)H * W, 4);
            for (int i = 0; i < H * W; i++) img[i] = rand_f32();
            scalar_stencil3x3_f32(img, H, W, W, filt, 0, ref); /* mode 0 = zero-pad */
            double t0 = now_ms();
            vDSP_imgfir(img, (vDSP_Length)H, (vDSP_Length)W, filt, vdsp_out, 3, 3);
            double vdsp_ms = now_ms() - t0;
            /* Compare interior [1..H-2, 1..W-2] where border convention matches identically. */
            double vdsp_max = 0.0;
            for (int y = 1; y < H - 1; y++)
                for (int x = 1; x < W - 1; x++) {
                    double d = fabs((double)vdsp_out[y * W + x] - (double)ref[y * W + x]);
                    if (d > vdsp_max) vdsp_max = d;
                }

            MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR32Float width:(NSUInteger)W height:(NSUInteger)H mipmapped:NO];
            td.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
            id<MTLTexture> tin = [dev newTextureWithDescriptor:td];
            id<MTLTexture> tout = [dev newTextureWithDescriptor:td];
            [tin replaceRegion:MTLRegionMake2D(0, 0, (NSUInteger)W, (NSUInteger)H) mipmapLevel:0 withBytes:img bytesPerRow:(NSUInteger)W * 4];
            MPSImageConvolution *conv = [[MPSImageConvolution alloc] initWithDevice:dev kernelWidth:3 kernelHeight:3 weights:filt];
            conv.edgeMode = MPSImageEdgeModeZero;
            id<MTLCommandBuffer> cbm = [queue commandBuffer];
            [conv encodeToCommandBuffer:cbm sourceTexture:tin destinationTexture:tout];
            [cbm commit];
            [cbm waitUntilCompleted];
            double mps_ms = ([cbm GPUEndTime] - [cbm GPUStartTime]) * 1000.0;
            [tout getBytes:mps_out bytesPerRow:(NSUInteger)W * 4 fromRegion:MTLRegionMake2D(0, 0, (NSUInteger)W, (NSUInteger)H) mipmapLevel:0];
            double mps_max = 0.0;
            for (int y = 1; y < H - 1; y++)
                for (int x = 1; x < W - 1; x++) {
                    double d = fabs((double)mps_out[y * W + x] - (double)ref[y * W + x]);
                    if (d > mps_max) mps_max = d;
                }
            free(img); free(ref); free(vdsp_out); free(mps_out);

            /* BNNS 3x3 Conv2d (1x4x64x64 -> 1x8x62x62 valid). */
            const int BC = 4, BO = 8, BH = 64, BW = 64, BOH = 62, BOW = 62;
            float *bx = (float *)malloc((size_t)BC * BH * BW * 4);
            float *bw = (float *)malloc((size_t)BO * BC * 9 * 4);
            float *bb = (float *)malloc((size_t)BO * 4);
            float *bref = (float *)malloc((size_t)BO * BOH * BOW * 4);
            float *bbnns = (float *)calloc((size_t)BO * BOH * BOW, 4);
            for (int i = 0; i < BC * BH * BW; i++) bx[i] = rand_f32() * 0.25f;
            for (int i = 0; i < BO * BC * 9; i++) bw[i] = rand_f32() * 0.25f;
            for (int i = 0; i < BO; i++) bb[i] = rand_f32() * 0.1f;
            scalar_conv2d_nchw_f32(bx, 1, BC, BH, BW, bw, BO, 3, 3, bb, 1, 1, 0, 0, 1, 1, bref, BOH, BOW);

            double bnns_ms = -1.0, bnns_max = -1.0;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            BNNSNDArrayDescriptor inDesc = {
                .flags = BNNSNDArrayFlagBackpropSet,
                .layout = BNNSDataLayoutImageCHW,
                .size = {(size_t)BW, (size_t)BH, (size_t)BC},
                .stride = {1, (size_t)BW, (size_t)BW * BH},
                .data = bx,
                .data_type = BNNSDataTypeFloat32,
            };
            BNNSNDArrayDescriptor outDesc = {
                .flags = BNNSNDArrayFlagBackpropSet,
                .layout = BNNSDataLayoutImageCHW,
                .size = {(size_t)BOW, (size_t)BOH, (size_t)BO},
                .stride = {1, (size_t)BOW, (size_t)BOW * BOH},
                .data = bbnns,
                .data_type = BNNSDataTypeFloat32,
            };
            BNNSLayerParametersConvolution lp = {
                .i_desc = inDesc,
                .w_desc = {
                    .layout = BNNSDataLayoutConvolutionWeightsOIHW,
                    .size = {3, 3, (size_t)BC, (size_t)BO},
                    .stride = {1, 3, 9, (size_t)BC * 9},
                    .data = bw,
                    .data_type = BNNSDataTypeFloat32,
                },
                .bias = {
                    .layout = BNNSDataLayoutVector,
                    .size = {(size_t)BO},
                    .data = bb,
                    .data_type = BNNSDataTypeFloat32,
                },
                .o_desc = outDesc,
                .x_stride = 1, .y_stride = 1,
                .x_dilation_stride = 1, .y_dilation_stride = 1,
                .x_padding = 0, .y_padding = 0,
                .groups = 1,
                .activation = {.function = BNNSActivationFunctionIdentity},
            };
            BNNSFilter bf = BNNSFilterCreateLayerConvolution(&lp, NULL);
            if (bf) {
                double tb0 = now_ms();
                int rc = BNNSFilterApply(bf, bx, bbnns);
                bnns_ms = now_ms() - tb0;
                BNNSFilterDestroy(bf);
                if (rc == 0) {
                    bnns_max = 0.0;
                    for (int i = 0; i < BO * BOH * BOW; i++) {
                        double d = fabs((double)bbnns[i] - (double)bref[i]);
                        if (d > bnns_max) bnns_max = d;
                    }
                }
            }
#pragma clang diagnostic pop
            free(bx); free(bw); free(bb); free(bref); free(bbnns);
            printf("  \"vendor_extra\": {\"vdsp_imgfir_512\":{\"ms\":%.4f,\"interior_max_abs_err\":%.9g},\"mps_image_conv_512\":{\"gpu_ms\":%.4f,\"interior_max_abs_err\":%.9g},\"bnns_conv_64x4x8\":{\"ms\":%.4f,\"max_abs_err\":%.9g}}\n",
                   vdsp_ms, vdsp_max, mps_ms, mps_max, bnns_ms, bnns_max);
        }
        printf("}\n");
    }
    return 0;
}
