#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <dispatch/dispatch.h>
#if defined(__aarch64__)
#include <arm_neon.h>
#endif

static void gemm_row_block(
    int i_start, int i_end, int n, int k,
    float alpha,
    const float *a, int lda, int trans_a,
    const float *b, int ldb, int trans_b,
    float beta,
    float *c, int ldc
) {
    /* Cache-blocked ikj order for contiguous B, plus transposed/strided fallback. */
    if (!trans_a && !trans_b) {
        for (int i = i_start; i < i_end; i++) {
            float *crow = c + (size_t)i * ldc;
            if (beta == 0.0f) {
                for (int j = 0; j < n; j++) crow[j] = 0.0f;
            } else if (beta != 1.0f) {
                for (int j = 0; j < n; j++) crow[j] *= beta;
            }
            const float *arow = a + (size_t)i * lda;
            for (int p = 0; p < k; p++) {
                float av = alpha * arow[p];
                const float *brow = b + (size_t)p * ldb;
#if defined(__aarch64__)
                float32x4_t va = vdupq_n_f32(av);
                int j = 0;
                for (; j + 16 <= n; j += 16) {
                    float32x4_t c0 = vld1q_f32(crow + j);
                    float32x4_t c1 = vld1q_f32(crow + j + 4);
                    float32x4_t c2 = vld1q_f32(crow + j + 8);
                    float32x4_t c3 = vld1q_f32(crow + j + 12);
                    c0 = vfmaq_f32(c0, va, vld1q_f32(brow + j));
                    c1 = vfmaq_f32(c1, va, vld1q_f32(brow + j + 4));
                    c2 = vfmaq_f32(c2, va, vld1q_f32(brow + j + 8));
                    c3 = vfmaq_f32(c3, va, vld1q_f32(brow + j + 12));
                    vst1q_f32(crow + j, c0);
                    vst1q_f32(crow + j + 4, c1);
                    vst1q_f32(crow + j + 8, c2);
                    vst1q_f32(crow + j + 12, c3);
                }
                for (; j < n; j++) crow[j] += av * brow[j];
#else
                for (int j = 0; j < n; j++) crow[j] += av * brow[j];
#endif
            }
        }
        return;
    }

    for (int i = i_start; i < i_end; i++) {
        for (int j = 0; j < n; j++) {
            float sum = 0.0f;
            for (int p = 0; p < k; p++) {
                float av = trans_a ? a[(size_t)p * lda + i] : a[(size_t)i * lda + p];
                float bv = trans_b ? b[(size_t)j * ldb + p] : b[(size_t)p * ldb + j];
                sum += av * bv;
            }
            float prev = (beta == 0.0f) ? 0.0f : beta * c[(size_t)i * ldc + j];
            c[(size_t)i * ldc + j] = alpha * sum + prev;
        }
    }
}

void simd_gemm_f32(
    int m, int n, int k,
    float alpha,
    const float *a, int lda, int trans_a,
    const float *b, int ldb, int trans_b,
    float beta,
    float *c, int ldc
) {
    const int tile = 16;
    if (m <= 32 || (int64_t)m * n * k < 262144) {
        gemm_row_block(0, m, n, k, alpha, a, lda, trans_a, b, ldb, trans_b, beta, c, ldc);
        return;
    }
    int blocks = (m + tile - 1) / tile;
    dispatch_apply((size_t)blocks, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t bi) {
        int i0 = (int)bi * tile;
        int i1 = i0 + tile;
        if (i1 > m) i1 = m;
        gemm_row_block(i0, i1, n, k, alpha, a, lda, trans_a, b, ldb, trans_b, beta, c, ldc);
    });
}

void simd_fused_affine_silu_f32(
    const float *x, size_t n, float scale, float bias, float *y
) {
    const size_t chunk = 65536;
    size_t blocks = (n + chunk - 1) / chunk;
    if (blocks <= 1) {
        for (size_t i = 0; i < n; i++) {
            float z = x[i] * scale + bias;
            float sig = (z >= 0.0f)
                ? (1.0f / (1.0f + expf(-z)))
                : (expf(z) / (1.0f + expf(z)));
            y[i] = z * sig;
        }
        return;
    }
    dispatch_apply(blocks, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t bi) {
        size_t s = bi * chunk;
        size_t e = s + chunk;
        if (e > n) e = n;
        for (size_t i = s; i < e; i++) {
            float z = x[i] * scale + bias;
            float sig = (z >= 0.0f)
                ? (1.0f / (1.0f + expf(-z)))
                : (expf(z) / (1.0f + expf(z)));
            y[i] = z * sig;
        }
    });
}

void simd_stencil3x3_f32_clamp(
    const float *src, int h, int w, int stride_y,
    const float k[9], float *dst
) {
    dispatch_apply((size_t)h, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t yi) {
        int y = (int)yi;
        float *out = dst + yi * w;
        if (y > 0 && y + 1 < h && w >= 6) {
            const float *r0 = src + (size_t)(y - 1) * stride_y;
            const float *r1 = src + (size_t)y * stride_y;
            const float *r2 = src + (size_t)(y + 1) * stride_y;
            /* Left edge (x = 0) */
            out[0] = r0[0]*k[0] + r0[0]*k[1] + r0[1]*k[2]
                   + r1[0]*k[3] + r1[0]*k[4] + r1[1]*k[5]
                   + r2[0]*k[6] + r2[0]*k[7] + r2[1]*k[8];
            int x = 1;
#if defined(__aarch64__)
            for (; x + 4 <= w - 1; x += 4) {
                float32x4_t acc = vmulq_n_f32(vld1q_f32(r0 + x - 1), k[0]);
                acc = vfmaq_n_f32(acc, vld1q_f32(r0 + x),     k[1]);
                acc = vfmaq_n_f32(acc, vld1q_f32(r0 + x + 1), k[2]);
                acc = vfmaq_n_f32(acc, vld1q_f32(r1 + x - 1), k[3]);
                acc = vfmaq_n_f32(acc, vld1q_f32(r1 + x),     k[4]);
                acc = vfmaq_n_f32(acc, vld1q_f32(r1 + x + 1), k[5]);
                acc = vfmaq_n_f32(acc, vld1q_f32(r2 + x - 1), k[6]);
                acc = vfmaq_n_f32(acc, vld1q_f32(r2 + x),     k[7]);
                acc = vfmaq_n_f32(acc, vld1q_f32(r2 + x + 1), k[8]);
                vst1q_f32(out + x, acc);
            }
#endif
            for (; x < w - 1; x++) {
                out[x] = r0[x-1]*k[0] + r0[x]*k[1] + r0[x+1]*k[2]
                       + r1[x-1]*k[3] + r1[x]*k[4] + r1[x+1]*k[5]
                       + r2[x-1]*k[6] + r2[x]*k[7] + r2[x+1]*k[8];
            }
            int e = w - 1;
            out[e] = r0[e-1]*k[0] + r0[e]*k[1] + r0[e]*k[2]
                   + r1[e-1]*k[3] + r1[e]*k[4] + r1[e]*k[5]
                   + r2[e-1]*k[6] + r2[e]*k[7] + r2[e]*k[8];
        } else {
            for (int x = 0; x < w; x++) {
                float sum = 0.0f;
                for (int ky = 0; ky < 3; ky++) {
                    int sy = y + ky - 1;
                    if (sy < 0) sy = 0;
                    if (sy >= h) sy = h - 1;
                    for (int kx = 0; kx < 3; kx++) {
                        int sx = x + kx - 1;
                        if (sx < 0) sx = 0;
                        if (sx >= w) sx = w - 1;
                        sum += src[(size_t)sy * stride_y + sx] * k[ky * 3 + kx];
                    }
                }
                out[x] = sum;
            }
        }
    });
}
