#include <math.h>
#include <stddef.h>
#include <stdint.h>

void scalar_gemm_f64(
    int m, int n, int k,
    double alpha,
    const double *a, int lda, int trans_a,
    const double *b, int ldb, int trans_b,
    double beta,
    double *c, int ldc
) {
    for (int i = 0; i < m; i++) {
        for (int j = 0; j < n; j++) {
            double sum = 0.0;
            double comp = 0.0;
            for (int p = 0; p < k; p++) {
                double av = trans_a ? a[(size_t)p * lda + i] : a[(size_t)i * lda + p];
                double bv = trans_b ? b[(size_t)j * ldb + p] : b[(size_t)p * ldb + j];
                double prod = av * bv;
                double t = sum + prod;
                if (fabs(sum) >= fabs(prod)) {
                    comp += (sum - t) + prod;
                } else {
                    comp += (prod - t) + sum;
                }
                sum = t;
            }
            double prev = (beta == 0.0) ? 0.0 : beta * c[(size_t)i * ldc + j];
            c[(size_t)i * ldc + j] = alpha * (sum + comp) + prev;
        }
    }
}

void scalar_gemm_f32(
    int m, int n, int k,
    float alpha,
    const float *a, int lda, int trans_a,
    const float *b, int ldb, int trans_b,
    float beta,
    float *c, int ldc
) {
    for (int i = 0; i < m; i++) {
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

void scalar_bmm_f32(
    int batch, int m, int n, int k,
    float alpha,
    const float *a, size_t stride_ba, int lda, int trans_a,
    const float *b, size_t stride_bb, int ldb, int trans_b,
    float beta,
    float *c, size_t stride_bc, int ldc
) {
    for (int bi = 0; bi < batch; bi++) {
        scalar_gemm_f32(
            m, n, k, alpha,
            a + (size_t)bi * stride_ba, lda, trans_a,
            b + (size_t)bi * stride_bb, ldb, trans_b,
            beta,
            c + (size_t)bi * stride_bc, ldc
        );
    }
}

static int clamp_coord(int v, int hi) {
    if (v < 0) return 0;
    if (v > hi) return hi;
    return v;
}

void scalar_stencil3x3_f32(
    const float *src, int h, int w, int stride_y,
    const float kernel[9],
    int mode, /* 0=zero, 1=clamp, 2=reflect */
    float *dst
) {
    for (int y = 0; y < h; y++) {
        for (int x = 0; x < w; x++) {
            float sum = 0.0f;
            for (int ky = 0; ky < 3; ky++) {
                int sy = y + ky - 1;
                if (sy < 0 || sy >= h) {
                    if (mode == 0) continue;
                    if (mode == 1) sy = clamp_coord(sy, h - 1);
                    else {
                        if (h == 1) sy = 0;
                        else {
                            int period = 2 * (h - 1);
                            int r = sy % period;
                            if (r < 0) r += period;
                            sy = (r > h - 1) ? (period - r) : r;
                        }
                    }
                }
                for (int kx = 0; kx < 3; kx++) {
                    int sx = x + kx - 1;
                    if (sx < 0 || sx >= w) {
                        if (mode == 0) continue;
                        if (mode == 1) sx = clamp_coord(sx, w - 1);
                        else {
                            if (w == 1) sx = 0;
                            else {
                                int period = 2 * (w - 1);
                                int r = sx % period;
                                if (r < 0) r += period;
                                sx = (r > w - 1) ? (period - r) : r;
                            }
                        }
                    }
                    sum += src[(size_t)sy * stride_y + sx] * kernel[ky * 3 + kx];
                }
            }
            dst[(size_t)y * w + x] = sum;
        }
    }
}

void scalar_conv2d_nchw_f32(
    const float *in, int n, int cin, int h_in, int w_in,
    const float *w, int cout, int kh, int kw,
    const float *bias,
    int sh, int sw, int ph, int pw, int dh, int dw,
    float *out, int h_out, int w_out
) {
    for (int bi = 0; bi < n; bi++) {
        for (int co = 0; co < cout; co++) {
            float bv = bias ? bias[co] : 0.0f;
            for (int oh = 0; oh < h_out; oh++) {
                for (int ow = 0; ow < w_out; ow++) {
                    double sum = (double)bv;
                    for (int ci = 0; ci < cin; ci++) {
                        for (int ry = 0; ry < kh; ry++) {
                            int iy = oh * sh + ry * dh - ph;
                            if (iy < 0 || iy >= h_in) continue;
                            for (int rx = 0; rx < kw; rx++) {
                                int ix = ow * sw + rx * dw - pw;
                                if (ix < 0 || ix >= w_in) continue;
                                size_t io = (((size_t)bi * cin + ci) * h_in + iy) * w_in + ix;
                                size_t wo = (((size_t)co * cin + ci) * kh + ry) * kw + rx;
                                sum += (double)in[io] * (double)w[wo];
                            }
                        }
                    }
                    out[(((size_t)bi * cout + co) * h_out + oh) * w_out + ow] = (float)sum;
                }
            }
        }
    }
}

void scalar_fused_affine_silu_f32(
    const float *x, size_t n, float scale, float bias, float *y
) {
    for (size_t i = 0; i < n; i++) {
        float z = x[i] * scale + bias;
        float sig = (z >= 0.0f)
            ? (1.0f / (1.0f + expf(-z)))
            : (expf(z) / (1.0f + expf(z)));
        y[i] = z * sig;
    }
}

void scalar_spmv_csr_f32(
    int rows, const uint32_t *row_ptr, const uint32_t *col_idx, const float *vals,
    const float *x, float *y
) {
    for (int r = 0; r < rows; r++) {
        double sum = 0.0;
        double comp = 0.0;
        for (uint32_t p = row_ptr[r]; p < row_ptr[r + 1]; p++) {
            double prod = (double)vals[p] * (double)x[col_idx[p]];
            double t = sum + prod;
            if (fabs(sum) >= fabs(prod)) comp += (sum - t) + prod;
            else comp += (prod - t) + sum;
            sum = t;
        }
        y[r] = (float)(sum + comp);
    }
}

double scalar_sum_neumaier_f64(const float *x, size_t n) {
    double sum = 0.0;
    double comp = 0.0;
    for (size_t i = 0; i < n; i++) {
        double v = (double)x[i];
        double t = sum + v;
        if (fabs(sum) >= fabs(v)) comp += (sum - t) + v;
        else comp += (v - t) + sum;
        sum = t;
    }
    return sum + comp;
}

void scalar_dft_f64(const double *re_in, const double *im_in, int n, int inverse, double *re_out, double *im_out) {
    const double tau = 6.283185307179586476925286766559;
    double sign = inverse ? 1.0 : -1.0;
    double inv_n = inverse ? (1.0 / (double)n) : 1.0;
    for (int k = 0; k < n; k++) {
        double sr = 0.0, cr = 0.0, si = 0.0, ci = 0.0;
        for (int j = 0; j < n; j++) {
            uint64_t mod = ((uint64_t)k * (uint64_t)j) % (uint64_t)n;
            double ang = sign * tau * ((double)mod / (double)n);
            double ca = cos(ang), sa = sin(ang);
            double tr = re_in[j] * ca - im_in[j] * sa;
            double ti = re_in[j] * sa + im_in[j] * ca;
            double xr = sr + tr;
            cr += (fabs(sr) >= fabs(tr)) ? ((sr - xr) + tr) : ((tr - xr) + sr);
            sr = xr;
            double xi = si + ti;
            ci += (fabs(si) >= fabs(ti)) ? ((si - xi) + ti) : ((ti - xi) + si);
            si = xi;
        }
        re_out[k] = (sr + cr) * inv_n;
        im_out[k] = (si + ci) * inv_n;
    }
}
