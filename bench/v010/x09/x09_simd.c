#include "x09_api.h"

#if defined(__aarch64__) || defined(__ARM_NEON)
#include <arm_neon.h>
#endif
#include <dispatch/dispatch.h>
#include <stdlib.h>

static void neon_conv3x3_relu_plane(
    const float *x, int cin, int h, int w,
    const float *w_co, float bias, float *out) {
    const size_t hw = (size_t)h * (size_t)w;
    for (int y = 0; y < h; ++y) {
        float *dst = out + (size_t)y * w;
        for (int ox = 0; ox < w; ++ox) dst[ox] = bias;
        for (int ci = 0; ci < cin; ++ci) {
            const float *xp = x + (size_t)ci * hw;
            const float *wc = w_co + (size_t)ci * 9u;
            for (int ky = 0; ky < 3; ++ky) {
                int sy = y + ky - 1;
                if (sy < 0 || sy >= h) continue;
                const float *xr = xp + (size_t)sy * w;
                float wk0 = wc[ky * 3 + 0];
                float wk1 = wc[ky * 3 + 1];
                float wk2 = wc[ky * 3 + 2];
#if defined(__aarch64__) || defined(__ARM_NEON)
                float32x4_t v0 = vdupq_n_f32(wk0);
                float32x4_t v1 = vdupq_n_f32(wk1);
                float32x4_t v2 = vdupq_n_f32(wk2);
                dst[0] += xr[0] * wk1 + xr[1] * wk2;
                int ox = 1;
                for (; ox + 4 < w; ox += 4) {
                    float32x4_t acc = vld1q_f32(dst + ox);
                    acc = vmlaq_f32(acc, vld1q_f32(xr + ox - 1), v0);
                    acc = vmlaq_f32(acc, vld1q_f32(xr + ox), v1);
                    acc = vmlaq_f32(acc, vld1q_f32(xr + ox + 1), v2);
                    vst1q_f32(dst + ox, acc);
                }
                for (; ox < w; ++ox) {
                    dst[ox] += xr[ox - 1] * wk0 + xr[ox] * wk1 + (ox + 1 < w ? xr[ox + 1] * wk2 : 0.0f);
                }
#else
                for (int ox = 0; ox < w; ++ox) {
                    if (ox > 0) dst[ox] += xr[ox - 1] * wk0;
                    dst[ox] += xr[ox] * wk1;
                    if (ox + 1 < w) dst[ox] += xr[ox + 1] * wk2;
                }
#endif
            }
        }
#if defined(__aarch64__) || defined(__ARM_NEON)
        float32x4_t z = vdupq_n_f32(0.0f);
        int ox = 0;
        for (; ox + 4 <= w; ox += 4) {
            vst1q_f32(dst + ox, vmaxq_f32(vld1q_f32(dst + ox), z));
        }
        for (; ox < w; ++ox) {
            if (dst[ox] < 0.0f) dst[ox] = 0.0f;
        }
#else
        for (int ox = 0; ox < w; ++ox) {
            if (dst[ox] < 0.0f) dst[ox] = 0.0f;
        }
#endif
    }
}

void x09_neon_cnn_f32(
    const uint8_t *img_u8, int batch, int row_stride_bytes, int batch_stride_bytes,
    const X09CnnModel *m, float *logits_out) {
    const int H = X09_IMG_H, W = X09_IMG_W, PH = H / 2, PW = W / 2;
    const size_t HW = (size_t)H * (size_t)W;
    const size_t PHW = (size_t)PH * (size_t)PW;
    float *x_all = (float *)malloc((size_t)batch * 3u * HW * sizeof(float));
    float *h1_all = (float *)malloc((size_t)batch * X09_C1_OUT * HW * sizeof(float));
    float *p1_all = (float *)malloc((size_t)batch * X09_C1_OUT * PHW * sizeof(float));
    float *h2_all = (float *)malloc((size_t)batch * X09_C2_OUT * PHW * sizeof(float));

    dispatch_apply((size_t)batch, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t bi) {
        int b = (int)bi;
        float *x = x_all + bi * 3u * HW;
        float *h1 = h1_all + bi * X09_C1_OUT * HW;
        float *p1 = p1_all + bi * X09_C1_OUT * PHW;
        float *h2 = h2_all + bi * X09_C2_OUT * PHW;
        x09_scalar_preprocess_nhwc_u8_to_nchw_f32(
            img_u8 + bi * (size_t)batch_stride_bytes, 1, H, W, row_stride_bytes, batch_stride_bytes, m->mean, m->std, x);
        for (int co = 0; co < X09_C1_OUT; ++co) {
            neon_conv3x3_relu_plane(x, 3, H, W, m->c1_w + (size_t)co * 27u, m->c1_b[co], h1 + (size_t)co * HW);
            const float *src = h1 + (size_t)co * HW;
            float *dst = p1 + (size_t)co * PHW;
            for (int oy = 0; oy < PH; ++oy) {
                for (int ox = 0; ox < PW; ++ox) {
                    float a = src[(oy * 2) * W + ox * 2];
                    float c = src[(oy * 2) * W + ox * 2 + 1];
                    float d = src[(oy * 2 + 1) * W + ox * 2];
                    float e = src[(oy * 2 + 1) * W + ox * 2 + 1];
                    float m0 = a > c ? a : c;
                    float m1 = d > e ? d : e;
                    dst[oy * PW + ox] = m0 > m1 ? m0 : m1;
                }
            }
        }
        float gap[X09_C2_OUT];
        for (int co = 0; co < X09_C2_OUT; ++co) {
            float *plane = h2 + (size_t)co * PHW;
            neon_conv3x3_relu_plane(p1, X09_C1_OUT, PH, PW, m->c2_w + (size_t)co * X09_C1_OUT * 9u, m->c2_b[co], plane);
            float gsum = 0.0f;
            for (size_t i = 0; i < PHW; ++i) gsum += plane[i];
            gap[co] = gsum / (float)PHW;
        }
        for (int cls = 0; cls < X09_NUM_CLASSES; ++cls) {
            float acc = m->fc_b[cls];
            for (int j = 0; j < X09_C2_OUT; ++j) acc += gap[j] * m->fc_w[cls * X09_C2_OUT + j];
            logits_out[b * X09_NUM_CLASSES + cls] = acc;
        }
    });

    free(x_all);
    free(h1_all);
    free(p1_all);
    free(h2_all);
}

static void neon_stencil_step_plane(
    const float *c, float *n, int h, int w, float center, float axial, float corner) {
#if defined(__aarch64__) || defined(__ARM_NEON)
    const float32x4_t vc = vdupq_n_f32(center);
    const float32x4_t va = vdupq_n_f32(axial);
    const float32x4_t vcr = vdupq_n_f32(corner);
#endif
    for (int y = 0; y < h; ++y) {
        const float *row_m = y > 0 ? c + (size_t)(y - 1) * w : NULL;
        const float *row_c = c + (size_t)y * w;
        const float *row_p = y + 1 < h ? c + (size_t)(y + 1) * w : NULL;
        float *dst = n + (size_t)y * w;
        // Left border (x = 0)
        {
            float cv = row_c[0];
            float nv = row_m ? row_m[0] : 0.0f;
            float sv = row_p ? row_p[0] : 0.0f;
            float ev = w > 1 ? row_c[1] : 0.0f;
            float ne = (row_m && w > 1) ? row_m[1] : 0.0f;
            float se = (row_p && w > 1) ? row_p[1] : 0.0f;
            dst[0] = center * cv + axial * (nv + sv + ev) + corner * (ne + se);
        }
        int x = 1;
#if defined(__aarch64__) || defined(__ARM_NEON)
        for (; x + 4 < w; x += 4) {
            float32x4_t cv = vld1q_f32(row_c + x);
            float32x4_t wv = vld1q_f32(row_c + x - 1);
            float32x4_t ev = vld1q_f32(row_c + x + 1);
            float32x4_t nv = row_m ? vld1q_f32(row_m + x) : vdupq_n_f32(0.0f);
            float32x4_t nw = row_m ? vld1q_f32(row_m + x - 1) : vdupq_n_f32(0.0f);
            float32x4_t ne = row_m ? vld1q_f32(row_m + x + 1) : vdupq_n_f32(0.0f);
            float32x4_t sv = row_p ? vld1q_f32(row_p + x) : vdupq_n_f32(0.0f);
            float32x4_t sw = row_p ? vld1q_f32(row_p + x - 1) : vdupq_n_f32(0.0f);
            float32x4_t se = row_p ? vld1q_f32(row_p + x + 1) : vdupq_n_f32(0.0f);
            float32x4_t asum = vaddq_f32(vaddq_f32(nv, sv), vaddq_f32(wv, ev));
            float32x4_t csum = vaddq_f32(vaddq_f32(nw, ne), vaddq_f32(sw, se));
            float32x4_t res = vmlaq_f32(vmlaq_f32(vmulq_f32(vc, cv), va, asum), vcr, csum);
            vst1q_f32(dst + x, res);
        }
#endif
        for (; x < w; ++x) {
            float cv = row_c[x];
            float nv = row_m ? row_m[x] : 0.0f;
            float sv = row_p ? row_p[x] : 0.0f;
            float wv = row_c[x - 1];
            float ev = x + 1 < w ? row_c[x + 1] : 0.0f;
            float nw = row_m ? row_m[x - 1] : 0.0f;
            float ne = (row_m && x + 1 < w) ? row_m[x + 1] : 0.0f;
            float sw = row_p ? row_p[x - 1] : 0.0f;
            float se = (row_p && x + 1 < w) ? row_p[x + 1] : 0.0f;
            dst[x] = center * cv + axial * (nv + sv + wv + ev) + corner * (nw + ne + sw + se);
        }
    }
}

void x09_neon_stencil_f32(
    const float *src, int batch, int h, int w,
    int row_pitch, int col_step, int batch_stride,
    float r, int steps, float *dst, float *scratch) {
    const size_t hw = (size_t)h * (size_t)w;
    const float corner = r / 6.0f;
    const float axial = 4.0f * r / 6.0f;
    const float center = 1.0f - 20.0f * r / 6.0f;

    dispatch_apply((size_t)batch, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t bi) {
        const float *s = src + bi * (size_t)batch_stride;
        float *cur = (steps % 2 == 0) ? (dst + bi * hw) : (scratch + bi * hw);
        float *nxt = (steps % 2 == 0) ? (scratch + bi * hw) : (dst + bi * hw);
        for (int y = 0; y < h; ++y) {
            for (int x = 0; x < w; ++x) {
                cur[(size_t)y * w + (size_t)x] = s[(size_t)y * row_pitch + (size_t)x * col_step];
            }
        }
        for (int st = 0; st < steps; ++st) {
            neon_stencil_step_plane(cur, nxt, h, w, center, axial, corner);
            float *tmp = cur;
            cur = nxt;
            nxt = tmp;
        }
    });
}
