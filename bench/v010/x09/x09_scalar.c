#include "x09_api.h"

#include <stdlib.h>
#include <string.h>

void x09_scalar_preprocess_nhwc_u8_to_nchw_f32(
    const uint8_t *src, int batch, int h, int w,
    int row_stride_bytes, int batch_stride_bytes,
    const float mean[3], const float std[3], float *dst) {
    size_t hw = (size_t)h * (size_t)w;
    size_t chw = 3u * hw;
    for (int b = 0; b < batch; ++b) {
        for (int y = 0; y < h; ++y) {
            const uint8_t *row = src + (size_t)b * (size_t)batch_stride_bytes + (size_t)y * (size_t)row_stride_bytes;
            for (int x = 0; x < w; ++x) {
                const uint8_t *px = row + (size_t)x * 3u;
                for (int c = 0; c < 3; ++c) {
                    float v = ((float)px[c] / 255.0f - mean[c]) / std[c];
                    dst[(size_t)b * chw + (size_t)c * hw + (size_t)y * (size_t)w + (size_t)x] = v;
                }
            }
        }
    }
}

void x09_scalar_cnn_conv1_relu_f32(
    const float *x, int batch, const X09CnnModel *m, float *h1_out) {
    const int H = X09_IMG_H, W = X09_IMG_W;
    const size_t HW = (size_t)H * (size_t)W;
    for (int b = 0; b < batch; ++b) {
        for (int co = 0; co < X09_C1_OUT; ++co) {
            for (int y = 0; y < H; ++y) {
                for (int ox = 0; ox < W; ++ox) {
                    float sum = m->c1_b[co];
                    for (int ci = 0; ci < 3; ++ci) {
                        for (int ky = 0; ky < 3; ++ky) {
                            int sy = y + ky - 1;
                            if (sy < 0 || sy >= H) continue;
                            for (int kx = 0; kx < 3; ++kx) {
                                int sx = ox + kx - 1;
                                if (sx < 0 || sx >= W) continue;
                                float xv = x[((size_t)b * 3u + (size_t)ci) * HW + (size_t)sy * (size_t)W + (size_t)sx];
                                float wv = m->c1_w[((size_t)co * 3u + (size_t)ci) * 9u + (size_t)ky * 3u + (size_t)kx];
                                sum = sum + xv * wv;
                            }
                        }
                    }
                    h1_out[((size_t)b * X09_C1_OUT + (size_t)co) * HW + (size_t)y * (size_t)W + (size_t)ox] =
                        sum > 0.0f ? sum : 0.0f;
                }
            }
        }
    }
}

void x09_scalar_cnn_f32(
    const uint8_t *img_u8, int batch, int row_stride_bytes, int batch_stride_bytes,
    const X09CnnModel *m, float *logits_out) {
    const int H = X09_IMG_H, W = X09_IMG_W, PH = H / 2, PW = W / 2;
    const size_t HW = (size_t)H * (size_t)W;
    const size_t PHW = (size_t)PH * (size_t)PW;
    float *x = (float *)malloc((size_t)batch * 3u * HW * sizeof(float));
    float *h1 = (float *)malloc((size_t)batch * X09_C1_OUT * HW * sizeof(float));
    float *p1 = (float *)malloc((size_t)batch * X09_C1_OUT * PHW * sizeof(float));
    x09_scalar_preprocess_nhwc_u8_to_nchw_f32(img_u8, batch, H, W, row_stride_bytes, batch_stride_bytes, m->mean, m->std, x);
    x09_scalar_cnn_conv1_relu_f32(x, batch, m, h1);

    for (int b = 0; b < batch; ++b) {
        for (int co = 0; co < X09_C1_OUT; ++co) {
            const float *src = h1 + ((size_t)b * X09_C1_OUT + (size_t)co) * HW;
            float *dst = p1 + ((size_t)b * X09_C1_OUT + (size_t)co) * PHW;
            for (int oy = 0; oy < PH; ++oy) {
                for (int ox = 0; ox < PW; ++ox) {
                    float a = src[(size_t)(oy * 2) * W + (size_t)(ox * 2)];
                    float c = src[(size_t)(oy * 2) * W + (size_t)(ox * 2 + 1)];
                    float d = src[(size_t)(oy * 2 + 1) * W + (size_t)(ox * 2)];
                    float e = src[(size_t)(oy * 2 + 1) * W + (size_t)(ox * 2 + 1)];
                    float m0 = a > c ? a : c;
                    float m1 = d > e ? d : e;
                    dst[(size_t)oy * PW + (size_t)ox] = m0 > m1 ? m0 : m1;
                }
            }
        }
        float gap[X09_C2_OUT];
        for (int co = 0; co < X09_C2_OUT; ++co) {
            float gsum = 0.0f;
            for (int y = 0; y < PH; ++y) {
                for (int ox = 0; ox < PW; ++ox) {
                    float sum = m->c2_b[co];
                    for (int ci = 0; ci < X09_C1_OUT; ++ci) {
                        for (int ky = 0; ky < 3; ++ky) {
                            int sy = y + ky - 1;
                            if (sy < 0 || sy >= PH) continue;
                            for (int kx = 0; kx < 3; ++kx) {
                                int sx = ox + kx - 1;
                                if (sx < 0 || sx >= PW) continue;
                                float xv = p1[((size_t)b * X09_C1_OUT + (size_t)ci) * PHW + (size_t)sy * PW + (size_t)sx];
                                float wv = m->c2_w[((size_t)co * X09_C1_OUT + (size_t)ci) * 9u + (size_t)ky * 3u + (size_t)kx];
                                sum = sum + xv * wv;
                            }
                        }
                    }
                    if (sum > 0.0f) gsum = gsum + sum;
                }
            }
            gap[co] = gsum / (float)PHW;
        }
        for (int cls = 0; cls < X09_NUM_CLASSES; ++cls) {
            float acc = m->fc_b[cls];
            for (int j = 0; j < X09_C2_OUT; ++j) {
                acc = acc + gap[j] * m->fc_w[(size_t)cls * X09_C2_OUT + (size_t)j];
            }
            logits_out[(size_t)b * X09_NUM_CLASSES + (size_t)cls] = acc;
        }
    }
    free(x);
    free(h1);
    free(p1);
}

void x09_scalar_cnn_f64(
    const uint8_t *img_u8, int batch, int row_stride_bytes, int batch_stride_bytes,
    const X09CnnModel *m, double *logits_out) {
    const int H = X09_IMG_H, W = X09_IMG_W, PH = H / 2, PW = W / 2;
    const size_t HW = (size_t)H * (size_t)W;
    const size_t PHW = (size_t)PH * (size_t)PW;
    double *x = (double *)malloc((size_t)batch * 3u * HW * sizeof(double));
    double *h1 = (double *)malloc((size_t)batch * X09_C1_OUT * HW * sizeof(double));
    double *p1 = (double *)malloc((size_t)batch * X09_C1_OUT * PHW * sizeof(double));
    for (int b = 0; b < batch; ++b) {
        for (int y = 0; y < H; ++y) {
            const uint8_t *row = img_u8 + (size_t)b * (size_t)batch_stride_bytes + (size_t)y * (size_t)row_stride_bytes;
            for (int ox = 0; ox < W; ++ox) {
                const uint8_t *px = row + (size_t)ox * 3u;
                for (int c = 0; c < 3; ++c) {
                    x[((size_t)b * 3u + (size_t)c) * HW + (size_t)y * W + (size_t)ox] =
                        ((double)px[c] / 255.0 - (double)m->mean[c]) / (double)m->std[c];
                }
            }
        }
        for (int co = 0; co < X09_C1_OUT; ++co) {
            for (int y = 0; y < H; ++y) {
                for (int ox = 0; ox < W; ++ox) {
                    double sum = (double)m->c1_b[co];
                    for (int ci = 0; ci < 3; ++ci) {
                        for (int ky = 0; ky < 3; ++ky) {
                            int sy = y + ky - 1;
                            if (sy < 0 || sy >= H) continue;
                            for (int kx = 0; kx < 3; ++kx) {
                                int sx = ox + kx - 1;
                                if (sx < 0 || sx >= W) continue;
                                sum += x[((size_t)b * 3u + (size_t)ci) * HW + (size_t)sy * W + (size_t)sx]
                                    * (double)m->c1_w[((size_t)co * 3u + (size_t)ci) * 9u + (size_t)ky * 3u + (size_t)kx];
                            }
                        }
                    }
                    h1[((size_t)b * X09_C1_OUT + (size_t)co) * HW + (size_t)y * W + (size_t)ox] = sum > 0.0 ? sum : 0.0;
                }
            }
            const double *src = h1 + ((size_t)b * X09_C1_OUT + (size_t)co) * HW;
            double *dst = p1 + ((size_t)b * X09_C1_OUT + (size_t)co) * PHW;
            for (int oy = 0; oy < PH; ++oy) {
                for (int ox = 0; ox < PW; ++ox) {
                    double a = src[(size_t)(oy * 2) * W + (size_t)(ox * 2)];
                    double c = src[(size_t)(oy * 2) * W + (size_t)(ox * 2 + 1)];
                    double d = src[(size_t)(oy * 2 + 1) * W + (size_t)(ox * 2)];
                    double e = src[(size_t)(oy * 2 + 1) * W + (size_t)(ox * 2 + 1)];
                    double m0 = a > c ? a : c;
                    double m1 = d > e ? d : e;
                    dst[(size_t)oy * PW + (size_t)ox] = m0 > m1 ? m0 : m1;
                }
            }
        }
        double gap[X09_C2_OUT];
        for (int co = 0; co < X09_C2_OUT; ++co) {
            double gsum = 0.0;
            for (int y = 0; y < PH; ++y) {
                for (int ox = 0; ox < PW; ++ox) {
                    double sum = (double)m->c2_b[co];
                    for (int ci = 0; ci < X09_C1_OUT; ++ci) {
                        for (int ky = 0; ky < 3; ++ky) {
                            int sy = y + ky - 1;
                            if (sy < 0 || sy >= PH) continue;
                            for (int kx = 0; kx < 3; ++kx) {
                                int sx = ox + kx - 1;
                                if (sx < 0 || sx >= PW) continue;
                                sum += p1[((size_t)b * X09_C1_OUT + (size_t)ci) * PHW + (size_t)sy * PW + (size_t)sx]
                                    * (double)m->c2_w[((size_t)co * X09_C1_OUT + (size_t)ci) * 9u + (size_t)ky * 3u + (size_t)kx];
                            }
                        }
                    }
                    if (sum > 0.0) gsum += sum;
                }
            }
            gap[co] = gsum / (double)PHW;
        }
        for (int cls = 0; cls < X09_NUM_CLASSES; ++cls) {
            double acc = (double)m->fc_b[cls];
            for (int j = 0; j < X09_C2_OUT; ++j) {
                acc += gap[j] * (double)m->fc_w[(size_t)cls * X09_C2_OUT + (size_t)j];
            }
            logits_out[(size_t)b * X09_NUM_CLASSES + (size_t)cls] = acc;
        }
    }
    free(x);
    free(h1);
    free(p1);
}

void x09_scalar_stencil_f32(
    const float *src, int batch, int h, int w,
    int row_pitch, int col_step, int batch_stride,
    float r, int steps, float *dst, float *scratch) {
    const size_t hw = (size_t)h * (size_t)w;
    const float corner = r / 6.0f;
    const float axial = 4.0f * r / 6.0f;
    const float center = 1.0f - 20.0f * r / 6.0f;
    float *cur = (steps % 2 == 0) ? dst : scratch;
    float *nxt = (steps % 2 == 0) ? scratch : dst;

    for (int b = 0; b < batch; ++b) {
        const float *s = src + (size_t)b * (size_t)batch_stride;
        float *c = cur + (size_t)b * hw;
        for (int y = 0; y < h; ++y) {
            for (int x = 0; x < w; ++x) {
                c[(size_t)y * w + (size_t)x] = s[(size_t)y * row_pitch + (size_t)x * col_step];
            }
        }
    }

    for (int st = 0; st < steps; ++st) {
        for (int b = 0; b < batch; ++b) {
            const float *c = cur + (size_t)b * hw;
            float *n = nxt + (size_t)b * hw;
            for (int y = 0; y < h; ++y) {
                for (int x = 0; x < w; ++x) {
                    float cv = c[(size_t)y * w + (size_t)x];
                    float nv = y > 0 ? c[(size_t)(y - 1) * w + (size_t)x] : 0.0f;
                    float sv = y + 1 < h ? c[(size_t)(y + 1) * w + (size_t)x] : 0.0f;
                    float wv = x > 0 ? c[(size_t)y * w + (size_t)(x - 1)] : 0.0f;
                    float ev = x + 1 < w ? c[(size_t)y * w + (size_t)(x + 1)] : 0.0f;
                    float nw = (y > 0 && x > 0) ? c[(size_t)(y - 1) * w + (size_t)(x - 1)] : 0.0f;
                    float ne = (y > 0 && x + 1 < w) ? c[(size_t)(y - 1) * w + (size_t)(x + 1)] : 0.0f;
                    float sw = (y + 1 < h && x > 0) ? c[(size_t)(y + 1) * w + (size_t)(x - 1)] : 0.0f;
                    float se = (y + 1 < h && x + 1 < w) ? c[(size_t)(y + 1) * w + (size_t)(x + 1)] : 0.0f;
                    n[(size_t)y * w + (size_t)x] = center * cv + axial * (nv + sv + wv + ev) + corner * (nw + ne + sw + se);
                }
            }
        }
        float *tmp = cur;
        cur = nxt;
        nxt = tmp;
    }
}

void x09_scalar_stencil_f64(
    const double *src, int batch, int h, int w,
    int row_pitch, int col_step, int batch_stride,
    double r, int steps, double *dst, double *scratch) {
    const size_t hw = (size_t)h * (size_t)w;
    const double corner = r / 6.0;
    const double axial = 4.0 * r / 6.0;
    const double center = 1.0 - 20.0 * r / 6.0;
    double *cur = (steps % 2 == 0) ? dst : scratch;
    double *nxt = (steps % 2 == 0) ? scratch : dst;

    for (int b = 0; b < batch; ++b) {
        const double *s = src + (size_t)b * (size_t)batch_stride;
        double *c = cur + (size_t)b * hw;
        for (int y = 0; y < h; ++y) {
            for (int x = 0; x < w; ++x) {
                c[(size_t)y * w + (size_t)x] = s[(size_t)y * row_pitch + (size_t)x * col_step];
            }
        }
    }

    for (int st = 0; st < steps; ++st) {
        for (int b = 0; b < batch; ++b) {
            const double *c = cur + (size_t)b * hw;
            double *n = nxt + (size_t)b * hw;
            for (int y = 0; y < h; ++y) {
                for (int x = 0; x < w; ++x) {
                    double cv = c[(size_t)y * w + (size_t)x];
                    double nv = y > 0 ? c[(size_t)(y - 1) * w + (size_t)x] : 0.0;
                    double sv = y + 1 < h ? c[(size_t)(y + 1) * w + (size_t)x] : 0.0;
                    double wv = x > 0 ? c[(size_t)y * w + (size_t)(x - 1)] : 0.0;
                    double ev = x + 1 < w ? c[(size_t)y * w + (size_t)(x + 1)] : 0.0;
                    double nw = (y > 0 && x > 0) ? c[(size_t)(y - 1) * w + (size_t)(x - 1)] : 0.0;
                    double ne = (y > 0 && x + 1 < w) ? c[(size_t)(y - 1) * w + (size_t)(x + 1)] : 0.0;
                    double sw = (y + 1 < h && x > 0) ? c[(size_t)(y + 1) * w + (size_t)(x - 1)] : 0.0;
                    double se = (y + 1 < h && x + 1 < w) ? c[(size_t)(y + 1) * w + (size_t)(x + 1)] : 0.0;
                    n[(size_t)y * w + (size_t)x] = center * cv + axial * (nv + sv + wv + ev) + corner * (nw + ne + sw + se);
                }
            }
        }
        double *tmp = cur;
        cur = nxt;
        nxt = tmp;
    }
}
