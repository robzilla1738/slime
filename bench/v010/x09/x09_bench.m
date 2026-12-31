#import <Accelerate/Accelerate.h>
#import <CommonCrypto/CommonDigest.h>
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <MetalPerformanceShaders/MetalPerformanceShaders.h>
#include <mach/mach.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "x09_api.h"

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec / 1.0e6;
}

static uint64_t current_rss_bytes(void) {
    mach_task_basic_info_data_t info;
    mach_msg_type_number_t count = MACH_TASK_BASIC_INFO_COUNT;
    if (task_info(mach_task_self(), MACH_TASK_BASIC_INFO, (task_info_t)&info, &count) != KERN_SUCCESS) {
        return 0;
    }
    return (uint64_t)info.resident_size;
}

static int cmp_double(const void *a, const void *b) {
    double da = *(const double *)a, db = *(const double *)b;
    return (da > db) - (da < db);
}

static double median_of(double *arr, int n) {
    qsort(arr, (size_t)n, sizeof(double), cmp_double);
    return (n % 2 == 1) ? arr[n / 2] : 0.5 * (arr[n / 2 - 1] + arr[n / 2]);
}

static double p95_of(double *arr, int n) {
    qsort(arr, (size_t)n, sizeof(double), cmp_double);
    int idx = (int)floor(0.95 * (double)(n - 1));
    if (idx < 0) idx = 0;
    if (idx >= n) idx = n - 1;
    return arr[idx];
}

static void sha256_hex_buf(const void *data, size_t len, char out_hex[65]) {
    unsigned char digest[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256(data, (CC_LONG)len, digest);
    static const char hx[] = "0123456789abcdef";
    for (int i = 0; i < CC_SHA256_DIGEST_LENGTH; ++i) {
        out_hex[i * 2] = hx[(digest[i] >> 4) & 0xf];
        out_hex[i * 2 + 1] = hx[digest[i] & 0xf];
    }
    out_hex[64] = '\0';
}

static void bytes_to_hex(const uint8_t *data, size_t len, char *out) {
    static const char hx[] = "0123456789abcdef";
    for (size_t i = 0; i < len; ++i) {
        out[i * 2] = hx[(data[i] >> 4) & 0xf];
        out[i * 2 + 1] = hx[data[i] & 0xf];
    }
    out[len * 2] = '\0';
}

static uint8_t *read_file_all(const char *path, size_t *out_len) {
    FILE *fp = fopen(path, "rb");
    if (!fp) return NULL;
    fseek(fp, 0, SEEK_END);
    long sz = ftell(fp);
    fseek(fp, 0, SEEK_SET);
    if (sz <= 0) { fclose(fp); return NULL; }
    uint8_t *buf = (uint8_t *)malloc((size_t)sz);
    if (!buf) { fclose(fp); return NULL; }
    size_t got = fread(buf, 1, (size_t)sz, fp);
    fclose(fp);
    if (got != (size_t)sz) { free(buf); return NULL; }
    *out_len = got;
    return buf;
}

static const char *kMetalShaders =
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "struct PrepParams { uint batch; uint h; uint w; uint row_stride; uint batch_stride; float3 mean; float3 std; };\n"
    "kernel void x09_preprocess_nhwc_to_nchw(\n"
    "    device const uchar *src [[buffer(0)]],\n"
    "    device float *dst [[buffer(1)]],\n"
    "    constant PrepParams &p [[buffer(2)]],\n"
    "    uint gid [[thread_position_in_grid]]) {\n"
    "    uint hw = p.h * p.w;\n"
    "    uint total = p.batch * hw;\n"
    "    if (gid >= total) return;\n"
    "    uint b = gid / hw;\n"
    "    uint rem = gid % hw;\n"
    "    uint y = rem / p.w;\n"
    "    uint x = rem % p.w;\n"
    "    uint sbase = b * p.batch_stride + y * p.row_stride + x * 3u;\n"
    "    uint dbase = b * 3u * hw + rem;\n"
    "    dst[dbase + 0u * hw] = (float(src[sbase + 0u]) / 255.0f - p.mean.x) / p.std.x;\n"
    "    dst[dbase + 1u * hw] = (float(src[sbase + 1u]) / 255.0f - p.mean.y) / p.std.y;\n"
    "    dst[dbase + 2u * hw] = (float(src[sbase + 2u]) / 255.0f - p.mean.z) / p.std.z;\n"
    "}\n"
    "struct ConvParams { uint batch; uint cin; uint cout; uint h; uint w; uint do_pool; };\n"
    "kernel void x09_conv3x3_relu(\n"
    "    device const float *inp [[buffer(0)]],\n"
    "    device const float *wt [[buffer(1)]],\n"
    "    device const float *bi [[buffer(2)]],\n"
    "    device float *out [[buffer(3)]],\n"
    "    constant ConvParams &p [[buffer(4)]],\n"
    "    uint gid [[thread_position_in_grid]]) {\n"
    "    uint hw = p.h * p.w;\n"
    "    uint total = p.batch * p.cout * hw;\n"
    "    if (gid >= total) return;\n"
    "    uint rem = gid;\n"
    "    uint x = rem % p.w; rem /= p.w;\n"
    "    uint y = rem % p.h; rem /= p.h;\n"
    "    uint co = rem % p.cout; uint b = rem / p.cout;\n"
    "    float sum = bi[co];\n"
    "    for (uint ci = 0; ci < p.cin; ++ci) {\n"
    "        uint in_base = (b * p.cin + ci) * hw;\n"
    "        uint w_base = (co * p.cin + ci) * 9u;\n"
    "        for (int ky = 0; ky < 3; ++ky) {\n"
    "            int sy = int(y) + ky - 1;\n"
    "            if (sy < 0 || sy >= int(p.h)) continue;\n"
    "            for (int kx = 0; kx < 3; ++kx) {\n"
    "                int sx = int(x) + kx - 1;\n"
    "                if (sx < 0 || sx >= int(p.w)) continue;\n"
    "                sum += inp[in_base + uint(sy) * p.w + uint(sx)] * wt[w_base + uint(ky * 3 + kx)];\n"
    "            }\n"
    "        }\n"
    "    }\n"
    "    out[gid] = sum > 0.0f ? sum : 0.0f;\n"
    "}\n"
    "kernel void x09_maxpool2x2(\n"
    "    device const float *inp [[buffer(0)]],\n"
    "    device float *out [[buffer(1)]],\n"
    "    constant ConvParams &p [[buffer(2)]],\n"
    "    uint gid [[thread_position_in_grid]]) {\n"
    "    uint ph = p.h / 2u;\n"
    "    uint pw = p.w / 2u;\n"
    "    uint phw = ph * pw;\n"
    "    uint total = p.batch * p.cout * phw;\n"
    "    if (gid >= total) return;\n"
    "    uint rem = gid;\n"
    "    uint ox = rem % pw; rem /= pw;\n"
    "    uint oy = rem % ph; rem /= ph;\n"
    "    uint c = rem % p.cout; uint b = rem / p.cout;\n"
    "    uint base = (b * p.cout + c) * p.h * p.w;\n"
    "    uint y0 = oy * 2u; uint x0 = ox * 2u;\n"
    "    float a = inp[base + y0 * p.w + x0];\n"
    "    float d = inp[base + y0 * p.w + x0 + 1u];\n"
    "    float e = inp[base + (y0 + 1u) * p.w + x0];\n"
    "    float f = inp[base + (y0 + 1u) * p.w + x0 + 1u];\n"
    "    out[gid] = max(max(a, d), max(e, f));\n"
    "}\n"
    "struct ReadoutParams { uint batch; uint c2; uint hw; uint classes; };\n"
    "kernel void x09_gap_linear(\n"
    "    device const float *h2 [[buffer(0)]],\n"
    "    device const float *fc_w [[buffer(1)]],\n"
    "    device const float *fc_b [[buffer(2)]],\n"
    "    device float *logits [[buffer(3)]],\n"
    "    constant ReadoutParams &p [[buffer(4)]],\n"
    "    uint gid [[thread_position_in_grid]]) {\n"
    "    uint total = p.batch * p.classes;\n"
    "    if (gid >= total) return;\n"
    "    uint b = gid / p.classes;\n"
    "    uint cls = gid % p.classes;\n"
    "    float acc = fc_b[cls];\n"
    "    for (uint c = 0; c < p.c2; ++c) {\n"
    "        uint base = (b * p.c2 + c) * p.hw;\n"
    "        float gsum = 0.0f;\n"
    "        for (uint i = 0; i < p.hw; ++i) gsum += h2[base + i];\n"
    "        acc += (gsum / float(p.hw)) * fc_w[cls * p.c2 + c];\n"
    "    }\n"
    "    logits[gid] = acc;\n"
    "}\n"
    "struct StencilParams { uint batch; uint h; uint w; uint row_pitch; uint col_step; uint batch_stride; float center; float axial; float corner; };\n"
    "kernel void x09_pack_strided(\n"
    "    device const float *src [[buffer(0)]],\n"
    "    device float *dst [[buffer(1)]],\n"
    "    constant StencilParams &p [[buffer(2)]],\n"
    "    uint gid [[thread_position_in_grid]]) {\n"
    "    uint hw = p.h * p.w;\n"
    "    if (gid >= p.batch * hw) return;\n"
    "    uint b = gid / hw; uint rem = gid % hw;\n"
    "    uint y = rem / p.w; uint x = rem % p.w;\n"
    "    dst[gid] = src[b * p.batch_stride + y * p.row_pitch + x * p.col_step];\n"
    "}\n"
    "kernel void x09_stencil9_step(\n"
    "    device const float *cur [[buffer(0)]],\n"
    "    device float *nxt [[buffer(1)]],\n"
    "    constant StencilParams &p [[buffer(2)]],\n"
    "    uint gid [[thread_position_in_grid]]) {\n"
    "    uint hw = p.h * p.w;\n"
    "    if (gid >= p.batch * hw) return;\n"
    "    uint b = gid / hw; uint rem = gid % hw;\n"
    "    int y = int(rem / p.w); int x = int(rem % p.w);\n"
    "    int H = int(p.h); int W = int(p.w);\n"
    "    uint base = b * hw;\n"
    "    float cv = cur[gid];\n"
    "    float nv = y > 0 ? cur[base + uint(y - 1) * p.w + uint(x)] : 0.0f;\n"
    "    float sv = y + 1 < H ? cur[base + uint(y + 1) * p.w + uint(x)] : 0.0f;\n"
    "    float wv = x > 0 ? cur[base + uint(y) * p.w + uint(x - 1)] : 0.0f;\n"
    "    float ev = x + 1 < W ? cur[base + uint(y) * p.w + uint(x + 1)] : 0.0f;\n"
    "    float nw = (y > 0 && x > 0) ? cur[base + uint(y - 1) * p.w + uint(x - 1)] : 0.0f;\n"
    "    float ne = (y > 0 && x + 1 < W) ? cur[base + uint(y - 1) * p.w + uint(x + 1)] : 0.0f;\n"
    "    float sw = (y + 1 < H && x > 0) ? cur[base + uint(y + 1) * p.w + uint(x - 1)] : 0.0f;\n"
    "    float se = (y + 1 < H && x + 1 < W) ? cur[base + uint(y + 1) * p.w + uint(x + 1)] : 0.0f;\n"
    "    nxt[gid] = p.center * cv + p.axial * (nv + sv + wv + ev) + p.corner * (nw + ne + sw + se);\n"
    "}\n";

typedef struct { uint32_t batch, h, w, row_stride, batch_stride; uint32_t pad[3]; float mean[4]; float std[4]; } GpuPrepParams;
typedef struct { uint32_t batch, cin, cout, h, w, do_pool; } GpuConvParams;
typedef struct { uint32_t batch, c2, hw, classes; } GpuReadoutParams;
typedef struct { uint32_t batch, h, w, row_pitch, col_step, batch_stride; float center, axial, corner; } GpuStencilParams;

static void accel_im2col_conv3x3_relu(
    const float *inp, int batch, int cin, int h, int w,
    const float *wt, const float *bias, int cout, float *col, float *out) {
    const int kdim = cin * 9;
    const int hw = h * w;
    for (int b = 0; b < batch; ++b) {
        const float *ib = inp + (size_t)b * cin * hw;
        float *ob = out + (size_t)b * cout * hw;
        for (int ci = 0; ci < cin; ++ci) {
            const float *ip = ib + (size_t)ci * hw;
            for (int ky = 0; ky < 3; ++ky) {
                for (int kx = 0; kx < 3; ++kx) {
                    float *cr = col + (size_t)(ci * 9 + ky * 3 + kx) * hw;
                    for (int y = 0; y < h; ++y) {
                        int sy = y + ky - 1;
                        if (sy < 0 || sy >= h) {
                            memset(cr + (size_t)y * w, 0, (size_t)w * sizeof(float));
                            continue;
                        }
                        for (int x = 0; x < w; ++x) {
                            int sx = x + kx - 1;
                            cr[(size_t)y * w + x] = (sx >= 0 && sx < w) ? ip[(size_t)sy * w + sx] : 0.0f;
                        }
                    }
                }
            }
        }
        cblas_sgemm(
            CblasRowMajor, CblasNoTrans, CblasNoTrans,
            cout, hw, kdim, 1.0f, wt, kdim, col, hw, 0.0f, ob, hw);
        for (int co = 0; co < cout; ++co) {
            float bv = bias[co];
            float *row = ob + (size_t)co * hw;
            for (int i = 0; i < hw; ++i) {
                float v = row[i] + bv;
                row[i] = v > 0.0f ? v : 0.0f;
            }
        }
    }
}

static void accel_cnn_f32(
    const uint8_t *img_u8, int batch, int row_stride_bytes, int batch_stride_bytes,
    const X09CnnModel *m, float *logits_out) {
    const int H = X09_IMG_H, W = X09_IMG_W, PH = H / 2, PW = W / 2;
    const size_t HW = (size_t)H * W, PHW = (size_t)PH * PW;
    float *x = (float *)malloc((size_t)batch * 3 * HW * sizeof(float));
    float *h1 = (float *)malloc((size_t)batch * X09_C1_OUT * HW * sizeof(float));
    float *p1 = (float *)malloc((size_t)batch * X09_C1_OUT * PHW * sizeof(float));
    float *h2 = (float *)malloc((size_t)batch * X09_C2_OUT * PHW * sizeof(float));
    float *col = (float *)malloc((size_t)X09_C1_OUT * 9 * HW * sizeof(float));
    x09_scalar_preprocess_nhwc_u8_to_nchw_f32(img_u8, batch, H, W, row_stride_bytes, batch_stride_bytes, m->mean, m->std, x);
    accel_im2col_conv3x3_relu(x, batch, 3, H, W, m->c1_w, m->c1_b, X09_C1_OUT, col, h1);
    for (int b = 0; b < batch; ++b) {
        for (int co = 0; co < X09_C1_OUT; ++co) {
            const float *src = h1 + ((size_t)b * X09_C1_OUT + co) * HW;
            float *dst = p1 + ((size_t)b * X09_C1_OUT + co) * PHW;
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
    }
    accel_im2col_conv3x3_relu(p1, batch, X09_C1_OUT, PH, PW, m->c2_w, m->c2_b, X09_C2_OUT, col, h2);
    float *gap = (float *)malloc((size_t)batch * X09_C2_OUT * sizeof(float));
    for (int b = 0; b < batch; ++b) {
        for (int co = 0; co < X09_C2_OUT; ++co) {
            float gsum = 0.0f;
            vDSP_sve(h2 + ((size_t)b * X09_C2_OUT + co) * PHW, 1, &gsum, (vDSP_Length)PHW);
            gap[b * X09_C2_OUT + co] = gsum / (float)PHW;
        }
    }
    cblas_sgemm(
        CblasRowMajor, CblasNoTrans, CblasTrans,
        batch, X09_NUM_CLASSES, X09_C2_OUT,
        1.0f, gap, X09_C2_OUT, m->fc_w, X09_C2_OUT, 0.0f, logits_out, X09_NUM_CLASSES);
    for (int b = 0; b < batch; ++b) {
        for (int cls = 0; cls < X09_NUM_CLASSES; ++cls) {
            logits_out[b * X09_NUM_CLASSES + cls] += m->fc_b[cls];
        }
    }
    free(gap); free(col); free(h2); free(p1); free(h1); free(x);
}

static void accel_stencil_f32(
    const float *src, int batch, int h, int w,
    int row_pitch, int col_step, int batch_stride,
    float r, int steps, float *dst, float *scratch) {
    const size_t hw = (size_t)h * w;
    const float corner = r / 6.0f, axial = 4.0f * r / 6.0f, center = 1.0f - 20.0f * r / 6.0f;
    float *cur = (steps % 2 == 0) ? dst : scratch;
    float *nxt = (steps % 2 == 0) ? scratch : dst;
    float *tmp_a = (float *)malloc((size_t)w * sizeof(float));
    float *tmp_c = (float *)malloc((size_t)w * sizeof(float));
    float *zero = (float *)calloc((size_t)w, sizeof(float));
    for (int b = 0; b < batch; ++b) {
        const float *s = src + (size_t)b * batch_stride;
        float *c = cur + (size_t)b * hw;
        for (int y = 0; y < h; ++y) {
            for (int x = 0; x < w; ++x) c[(size_t)y * w + x] = s[(size_t)y * row_pitch + (size_t)x * col_step];
        }
    }
    for (int st = 0; st < steps; ++st) {
        for (int b = 0; b < batch; ++b) {
            const float *c = cur + (size_t)b * hw;
            float *n = nxt + (size_t)b * hw;
            for (int y = 0; y < h; ++y) {
                const float *rm = y > 0 ? c + (size_t)(y - 1) * w : zero;
                const float *rc = c + (size_t)y * w;
                const float *rp = y + 1 < h ? c + (size_t)(y + 1) * w : zero;
                float *nr = n + (size_t)y * w;
                // Safe shifted diagonal sum + horizontal axial sum via vDSP
                vDSP_vadd(rm, 1, rp, 1, tmp_a, 1, (vDSP_Length)w);
                nr[0] = center * rc[0] + axial * (tmp_a[0] + rc[1]) + corner * tmp_a[1];
                if (w > 2) {
                    vDSP_Length mid = (vDSP_Length)(w - 2);
                    vDSP_vadd(rc, 1, rc + 2, 1, tmp_c, 1, mid);
                    vDSP_vadd(tmp_a + 1, 1, tmp_c, 1, tmp_c, 1, mid);
                    vDSP_vsmul(tmp_c, 1, &axial, nr + 1, 1, mid);
                    vDSP_vsma(rc + 1, 1, &center, nr + 1, 1, nr + 1, 1, mid);
                    vDSP_vadd(tmp_a, 1, tmp_a + 2, 1, tmp_c, 1, mid);
                    vDSP_vsma(tmp_c, 1, &corner, nr + 1, 1, nr + 1, 1, mid);
                }
                nr[w - 1] = center * rc[w - 1] + axial * (tmp_a[w - 1] + rc[w - 2]) + corner * tmp_a[w - 2];
            }
        }
        float *swap = cur; cur = nxt; nxt = swap;
    }
    free(zero); free(tmp_c); free(tmp_a);
}

@interface X09ConvDataSource : NSObject <MPSCNNConvolutionDataSource>
@property (nonatomic, assign) NSUInteger cin;
@property (nonatomic, assign) NSUInteger cout;
@property (nonatomic, strong) NSData *weightsOIHW;
@property (nonatomic, strong) NSData *biasData;
@property (nonatomic, strong) MPSCNNConvolutionDescriptor *desc;
@end

@implementation X09ConvDataSource
- (MPSDataType)dataType { return MPSDataTypeFloat32; }
- (MPSCNNConvolutionDescriptor *)descriptor { return self.desc; }
- (void *)weights { return (void *)self.weightsOIHW.bytes; }
- (float *)biasTerms { return (float *)self.biasData.bytes; }
- (BOOL)load { return YES; }
- (void)purge {}
- (NSString *)label { return @"x09_conv3x3"; }
- (id)copyWithZone:(NSZone *)zone { (void)zone; return self; }
@end

static NSData *transpose_oihw_to_ohwi(const float *w, int cout, int cin) {
    size_t n = (size_t)cout * cin * 9;
    float *buf = (float *)malloc(n * sizeof(float));
    for (int co = 0; co < cout; ++co) {
        for (int ky = 0; ky < 3; ++ky) {
            for (int kx = 0; kx < 3; ++kx) {
                for (int ci = 0; ci < cin; ++ci) {
                    buf[(((size_t)co * 3 + ky) * 3 + kx) * cin + ci] =
                        w[((size_t)co * cin + ci) * 9 + ky * 3 + kx];
                }
            }
        }
    }
    return [NSData dataWithBytesNoCopy:buf length:n * sizeof(float) freeWhenDone:YES];
}

typedef struct {
    id<MTLDevice> device;
    id<MTLCommandQueue> queue;
    id<MTLComputePipelineState> pso_prep;
    id<MTLComputePipelineState> pso_conv;
    id<MTLComputePipelineState> pso_pool;
    id<MTLComputePipelineState> pso_gap;
    id<MTLComputePipelineState> pso_pack;
    id<MTLComputePipelineState> pso_stencil;
} MetalCtx;

static id<MTLComputePipelineState> make_pso(id<MTLDevice> dev, id<MTLLibrary> lib, NSString *name, NSError **err) {
    id<MTLFunction> fn = [lib newFunctionWithName:name];
    return fn ? [dev newComputePipelineStateWithFunction:fn error:err] : nil;
}

static int init_metal(MetalCtx *ctx, int fast_math) {
    ctx->device = MTLCreateSystemDefaultDevice();
    if (!ctx->device) return X09_ERR_ROUTE_UNAVAILABLE;
    ctx->queue = [ctx->device newCommandQueue];
    if (!ctx->queue) return X09_ERR_DEVICE;
    MTLCompileOptions *opts = [[MTLCompileOptions alloc] init];
    opts.mathMode = fast_math ? MTLMathModeFast : MTLMathModeSafe;
    NSError *err = nil;
    id<MTLLibrary> lib = [ctx->device newLibraryWithSource:[NSString stringWithUTF8String:kMetalShaders] options:opts error:&err];
    if (!lib) {
        fprintf(stderr, "Metal compile failed: %s\n", err ? err.localizedDescription.UTF8String : "unknown");
        return X09_ERR_DEVICE;
    }
    ctx->pso_prep = make_pso(ctx->device, lib, @"x09_preprocess_nhwc_to_nchw", &err);
    ctx->pso_conv = make_pso(ctx->device, lib, @"x09_conv3x3_relu", &err);
    ctx->pso_pool = make_pso(ctx->device, lib, @"x09_maxpool2x2", &err);
    ctx->pso_gap = make_pso(ctx->device, lib, @"x09_gap_linear", &err);
    ctx->pso_pack = make_pso(ctx->device, lib, @"x09_pack_strided", &err);
    ctx->pso_stencil = make_pso(ctx->device, lib, @"x09_stencil9_step", &err);
    if (!ctx->pso_prep || !ctx->pso_conv || !ctx->pso_pool || !ctx->pso_gap || !ctx->pso_pack || !ctx->pso_stencil) {
        return X09_ERR_DEVICE;
    }
    return X09_OK;
}

static void dispatch_1d(id<MTLComputeCommandEncoder> enc, id<MTLComputePipelineState> pso, NSUInteger n) {
    NSUInteger tg = MIN(pso.maxTotalThreadsPerThreadgroup, (NSUInteger)64);
    [enc setComputePipelineState:pso];
    [enc dispatchThreads:MTLSizeMake(n, 1, 1) threadsPerThreadgroup:MTLSizeMake(tg, 1, 1)];
}

static int run_metal_cnn(
    MetalCtx *ctx, const uint8_t *img_u8, size_t img_bytes,
    int row_stride_bytes, int batch_stride_bytes, const X09CnnModel *m,
    const X09Request *req, X09Receipt *out, float *logits_out) {
    const int B = req->batch, H = X09_IMG_H, W = X09_IMG_W, PH = H / 2, PW = W / 2;
    const size_t HW = (size_t)H * W, PHW = (size_t)PH * PW;
    uint64_t base_alloc = ctx->device.currentAllocatedSize;
    uint64_t peak = base_alloc;
    @autoreleasepool {
        id<MTLBuffer> b_src = [ctx->device newBufferWithBytes:img_u8 length:img_bytes options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_x = [ctx->device newBufferWithLength:(size_t)B * 3 * HW * 4 options:MTLResourceStorageModePrivate];
        id<MTLBuffer> b_h1 = [ctx->device newBufferWithLength:(size_t)B * X09_C1_OUT * HW * 4 options:MTLResourceStorageModePrivate];
        id<MTLBuffer> b_p1 = [ctx->device newBufferWithLength:(size_t)B * X09_C1_OUT * PHW * 4 options:MTLResourceStorageModePrivate];
        id<MTLBuffer> b_h2 = [ctx->device newBufferWithLength:(size_t)B * X09_C2_OUT * PHW * 4 options:MTLResourceStorageModePrivate];
        id<MTLBuffer> b_out = [ctx->device newBufferWithLength:(size_t)B * X09_NUM_CLASSES * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_c1w = [ctx->device newBufferWithBytes:m->c1_w length:X09_C1_OUT * 27 * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_c1b = [ctx->device newBufferWithBytes:m->c1_b length:X09_C1_OUT * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_c2w = [ctx->device newBufferWithBytes:m->c2_w length:X09_C2_OUT * X09_C1_OUT * 9 * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_c2b = [ctx->device newBufferWithBytes:m->c2_b length:X09_C2_OUT * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_fcw = [ctx->device newBufferWithBytes:m->fc_w length:X09_NUM_CLASSES * X09_C2_OUT * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_fcb = [ctx->device newBufferWithBytes:m->fc_b length:X09_NUM_CLASSES * 4 options:MTLResourceStorageModeShared];
        uint64_t live = ctx->device.currentAllocatedSize;
        if (live > peak) peak = live;

        GpuPrepParams pp = { (uint32_t)B, (uint32_t)H, (uint32_t)W, (uint32_t)row_stride_bytes, (uint32_t)batch_stride_bytes, {0u, 0u, 0u},
                             {m->mean[0], m->mean[1], m->mean[2], 0.0f}, {m->std[0], m->std[1], m->std[2], 0.0f} };
        GpuConvParams cp1 = { (uint32_t)B, 3u, X09_C1_OUT, (uint32_t)H, (uint32_t)W, 1u };
        GpuConvParams cp2 = { (uint32_t)B, X09_C1_OUT, X09_C2_OUT, (uint32_t)PH, (uint32_t)PW, 0u };
        GpuReadoutParams rp = { (uint32_t)B, X09_C2_OUT, (uint32_t)PHW, X09_NUM_CLASSES };

        int total_runs = req->warmup + req->iters;
        double *times = (double *)malloc((size_t)req->iters * sizeof(double));
        double *gpu_times = (double *)malloc((size_t)req->iters * sizeof(double));
        for (int it = 0; it < total_runs; ++it) {
            double t0 = now_ms();
            id<MTLBuffer> run_src = b_src;
            id<MTLBuffer> run_out = b_out;
            if (!req->resident) {
                run_src = [ctx->device newBufferWithBytes:img_u8 length:img_bytes options:MTLResourceStorageModeShared];
                run_out = [ctx->device newBufferWithLength:(size_t)B * X09_NUM_CLASSES * 4 options:MTLResourceStorageModeShared];
            }
            id<MTLCommandBuffer> cb = [ctx->queue commandBuffer];
            id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
            [enc setBuffer:run_src offset:0 atIndex:0];
            [enc setBuffer:b_x offset:0 atIndex:1];
            [enc setBytes:&pp length:sizeof(pp) atIndex:2];
            dispatch_1d(enc, ctx->pso_prep, (NSUInteger)B * HW);

            [enc setBuffer:b_x offset:0 atIndex:0];
            [enc setBuffer:b_c1w offset:0 atIndex:1];
            [enc setBuffer:b_c1b offset:0 atIndex:2];
            [enc setBuffer:b_h1 offset:0 atIndex:3];
            [enc setBytes:&cp1 length:sizeof(cp1) atIndex:4];
            dispatch_1d(enc, ctx->pso_conv, (NSUInteger)B * X09_C1_OUT * HW);

            [enc setBuffer:b_h1 offset:0 atIndex:0];
            [enc setBuffer:b_p1 offset:0 atIndex:1];
            [enc setBytes:&cp1 length:sizeof(cp1) atIndex:2];
            dispatch_1d(enc, ctx->pso_pool, (NSUInteger)B * X09_C1_OUT * PHW);

            [enc setBuffer:b_p1 offset:0 atIndex:0];
            [enc setBuffer:b_c2w offset:0 atIndex:1];
            [enc setBuffer:b_c2b offset:0 atIndex:2];
            [enc setBuffer:b_h2 offset:0 atIndex:3];
            [enc setBytes:&cp2 length:sizeof(cp2) atIndex:4];
            dispatch_1d(enc, ctx->pso_conv, (NSUInteger)B * X09_C2_OUT * PHW);

            [enc setBuffer:b_h2 offset:0 atIndex:0];
            [enc setBuffer:b_fcw offset:0 atIndex:1];
            [enc setBuffer:b_fcb offset:0 atIndex:2];
            [enc setBuffer:run_out offset:0 atIndex:3];
            [enc setBytes:&rp length:sizeof(rp) atIndex:4];
            dispatch_1d(enc, ctx->pso_gap, (NSUInteger)B * X09_NUM_CLASSES);
            [enc endEncoding];
            [cb commit];
            [cb waitUntilCompleted];
            if (cb.status != MTLCommandBufferStatusCompleted) {
                free(times); free(gpu_times);
                return X09_ERR_DEVICE;
            }
            if (!req->resident) {
                memcpy(logits_out, run_out.contents, (size_t)B * X09_NUM_CLASSES * sizeof(float));
            }
            double t1 = now_ms();
            if (it >= req->warmup) {
                times[it - req->warmup] = t1 - t0;
                gpu_times[it - req->warmup] = (cb.GPUEndTime - cb.GPUStartTime) * 1000.0;
            }
        }
        if (req->resident) {
            memcpy(logits_out, b_out.contents, (size_t)B * X09_NUM_CLASSES * sizeof(float));
        }
        out->median_ms = median_of(times, req->iters);
        out->p95_ms = p95_of(times, req->iters);
        out->gpu_median_ms = median_of(gpu_times, req->iters);
        out->throughput = (double)B / (out->median_ms / 1000.0);
        out->device_alloc_bytes = live - base_alloc;
        out->device_peak_bytes = peak - base_alloc;
        out->upload_bytes = req->resident ? 0 : (uint64_t)img_bytes;
        out->readback_bytes = req->resident ? 0 : (uint64_t)(B * X09_NUM_CLASSES * 4);
        free(times); free(gpu_times);
    }
    uint64_t after_alloc = ctx->device.currentAllocatedSize;
    out->device_reclaimed_delta = (int64_t)after_alloc - (int64_t)base_alloc;
    return X09_OK;
}

static int run_mps_cnn(
    MetalCtx *ctx, const uint8_t *img_u8, size_t img_bytes,
    int row_stride_bytes, int batch_stride_bytes, const X09CnnModel *m,
    const X09Request *req, X09Receipt *out, float *logits_out) {
    const int B = req->batch, H = X09_IMG_H, W = X09_IMG_W, PH = H / 2, PW = W / 2;
    const size_t HW = (size_t)H * W, PHW = (size_t)PH * PW;
    uint64_t base_alloc = ctx->device.currentAllocatedSize;
    uint64_t peak = base_alloc;
    @autoreleasepool {
        // Prepare normalized float32 NCHW on Metal then feed into real MPSCNNConvolution + MPSCNNPoolingMax
        id<MTLBuffer> b_src = [ctx->device newBufferWithBytes:img_u8 length:img_bytes options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_x = [ctx->device newBufferWithLength:(size_t)B * 3 * HW * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_h2 = [ctx->device newBufferWithLength:(size_t)B * X09_C2_OUT * PHW * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_fcw = [ctx->device newBufferWithBytes:m->fc_w length:X09_NUM_CLASSES * X09_C2_OUT * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_fcb = [ctx->device newBufferWithBytes:m->fc_b length:X09_NUM_CLASSES * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_out = [ctx->device newBufferWithLength:(size_t)B * X09_NUM_CLASSES * 4 options:MTLResourceStorageModeShared];

        MPSCNNConvolutionDescriptor *d1 = [MPSCNNConvolutionDescriptor cnnConvolutionDescriptorWithKernelWidth:3 kernelHeight:3 inputFeatureChannels:3 outputFeatureChannels:X09_C1_OUT];
        d1.fusedNeuronDescriptor = [MPSNNNeuronDescriptor cnnNeuronDescriptorWithType:MPSCNNNeuronTypeReLU a:0.0f];
        X09ConvDataSource *ds1 = [[X09ConvDataSource alloc] init];
        ds1.cin = 3; ds1.cout = X09_C1_OUT; ds1.desc = d1;
        ds1.weightsOIHW = transpose_oihw_to_ohwi(m->c1_w, X09_C1_OUT, 3);
        ds1.biasData = [NSData dataWithBytes:m->c1_b length:X09_C1_OUT * 4];
        MPSCNNConvolution *conv1 = [[MPSCNNConvolution alloc] initWithDevice:ctx->device weights:ds1];
        conv1.edgeMode = MPSImageEdgeModeZero;
        conv1.offset = (MPSOffset){0, 0, 0};
        conv1.accumulatorPrecisionOption = MPSNNConvolutionAccumulatorPrecisionOptionFloat;

        MPSCNNPoolingMax *pool1 = [[MPSCNNPoolingMax alloc] initWithDevice:ctx->device kernelWidth:2 kernelHeight:2 strideInPixelsX:2 strideInPixelsY:2];
        pool1.edgeMode = MPSImageEdgeModeZero;
        pool1.offset = (MPSOffset){1, 1, 0};

        MPSCNNConvolutionDescriptor *d2 = [MPSCNNConvolutionDescriptor cnnConvolutionDescriptorWithKernelWidth:3 kernelHeight:3 inputFeatureChannels:X09_C1_OUT outputFeatureChannels:X09_C2_OUT];
        d2.fusedNeuronDescriptor = [MPSNNNeuronDescriptor cnnNeuronDescriptorWithType:MPSCNNNeuronTypeReLU a:0.0f];
        X09ConvDataSource *ds2 = [[X09ConvDataSource alloc] init];
        ds2.cin = X09_C1_OUT; ds2.cout = X09_C2_OUT; ds2.desc = d2;
        ds2.weightsOIHW = transpose_oihw_to_ohwi(m->c2_w, X09_C2_OUT, X09_C1_OUT);
        ds2.biasData = [NSData dataWithBytes:m->c2_b length:X09_C2_OUT * 4];
        MPSCNNConvolution *conv2 = [[MPSCNNConvolution alloc] initWithDevice:ctx->device weights:ds2];
        conv2.edgeMode = MPSImageEdgeModeZero;
        conv2.offset = (MPSOffset){0, 0, 0};
        conv2.accumulatorPrecisionOption = MPSNNConvolutionAccumulatorPrecisionOptionFloat;

        MPSImageDescriptor *id_in = [MPSImageDescriptor imageDescriptorWithChannelFormat:MPSImageFeatureChannelFormatFloat32 width:W height:H featureChannels:3 numberOfImages:1 usage:MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite];
        MPSImageDescriptor *id_h1 = [MPSImageDescriptor imageDescriptorWithChannelFormat:MPSImageFeatureChannelFormatFloat32 width:W height:H featureChannels:X09_C1_OUT numberOfImages:1 usage:MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite];
        MPSImageDescriptor *id_p1 = [MPSImageDescriptor imageDescriptorWithChannelFormat:MPSImageFeatureChannelFormatFloat32 width:PW height:PH featureChannels:X09_C1_OUT numberOfImages:1 usage:MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite];
        MPSImageDescriptor *id_h2 = [MPSImageDescriptor imageDescriptorWithChannelFormat:MPSImageFeatureChannelFormatFloat32 width:PW height:PH featureChannels:X09_C2_OUT numberOfImages:1 usage:MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite];

        NSMutableArray<MPSImage *> *batch_in = [NSMutableArray arrayWithCapacity:(NSUInteger)B];
        NSMutableArray<MPSImage *> *batch_h1 = [NSMutableArray arrayWithCapacity:(NSUInteger)B];
        NSMutableArray<MPSImage *> *batch_p1 = [NSMutableArray arrayWithCapacity:(NSUInteger)B];
        NSMutableArray<MPSImage *> *batch_h2 = [NSMutableArray arrayWithCapacity:(NSUInteger)B];
        for (int b = 0; b < B; ++b) {
            [batch_in addObject:[[MPSImage alloc] initWithDevice:ctx->device imageDescriptor:id_in]];
            [batch_h1 addObject:[[MPSImage alloc] initWithDevice:ctx->device imageDescriptor:id_h1]];
            [batch_p1 addObject:[[MPSImage alloc] initWithDevice:ctx->device imageDescriptor:id_p1]];
            [batch_h2 addObject:[[MPSImage alloc] initWithDevice:ctx->device imageDescriptor:id_h2]];
        }

        GpuPrepParams pp = { (uint32_t)B, (uint32_t)H, (uint32_t)W, (uint32_t)row_stride_bytes, (uint32_t)batch_stride_bytes, {0u, 0u, 0u},
                             {m->mean[0], m->mean[1], m->mean[2], 0.0f}, {m->std[0], m->std[1], m->std[2], 0.0f} };
        GpuReadoutParams rp = { (uint32_t)B, X09_C2_OUT, (uint32_t)PHW, X09_NUM_CLASSES };

        // Pre-fill reusable MPSImage helper
        float *stage_in = (float *)malloc((size_t)4 * HW * sizeof(float));
        float *stage_out = (float *)malloc((size_t)4 * PHW * sizeof(float));
        uint64_t live = ctx->device.currentAllocatedSize;
        if (live > peak) peak = live;

        int total_runs = req->warmup + req->iters;
        double *times = (double *)malloc((size_t)req->iters * sizeof(double));
        double *gpu_times = (double *)malloc((size_t)req->iters * sizeof(double));
        for (int it = 0; it < total_runs; ++it) {
            double t0 = now_ms();
            if (!req->resident || it == 0) {
                x09_scalar_preprocess_nhwc_u8_to_nchw_f32(img_u8, B, H, W, row_stride_bytes, batch_stride_bytes, m->mean, m->std, (float *)b_x.contents);
                float *xp = (float *)b_x.contents;
                for (int b = 0; b < B; ++b) {
                    for (size_t i = 0; i < HW; ++i) {
                        stage_in[i * 4 + 0] = xp[(b * 3 + 0) * HW + i];
                        stage_in[i * 4 + 1] = xp[(b * 3 + 1) * HW + i];
                        stage_in[i * 4 + 2] = xp[(b * 3 + 2) * HW + i];
                        stage_in[i * 4 + 3] = 0.0f;
                    }
                    [batch_in[(NSUInteger)b].texture replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 slice:0 withBytes:stage_in bytesPerRow:(NSUInteger)W * 16 bytesPerImage:0];
                }
            }
            (void)pp;
            id<MTLCommandBuffer> cb = [ctx->queue commandBuffer];
            [conv1 encodeBatchToCommandBuffer:cb sourceImages:batch_in destinationImages:batch_h1];
            [pool1 encodeBatchToCommandBuffer:cb sourceImages:batch_h1 destinationImages:batch_p1];
            [conv2 encodeBatchToCommandBuffer:cb sourceImages:batch_p1 destinationImages:batch_h2];
            [cb commit];
            [cb waitUntilCompleted];
            if (cb.status != MTLCommandBufferStatusCompleted) {
                free(stage_in); free(stage_out); free(times); free(gpu_times);
                return X09_ERR_DEVICE;
            }

            if (!req->resident || it == total_runs - 1) {
                float *h2p = (float *)b_h2.contents;
                for (int b = 0; b < B; ++b) {
                    for (int sl = 0; sl < X09_C2_OUT / 4; ++sl) {
                        [batch_h2[(NSUInteger)b].texture getBytes:stage_out bytesPerRow:(NSUInteger)PW * 16 bytesPerImage:0 fromRegion:MTLRegionMake2D(0, 0, PW, PH) mipmapLevel:0 slice:(NSUInteger)sl];
                        for (int ch = 0; ch < 4; ++ch) {
                            int co = sl * 4 + ch;
                            for (size_t i = 0; i < PHW; ++i) {
                                h2p[((size_t)b * X09_C2_OUT + co) * PHW + i] = stage_out[i * 4 + ch];
                            }
                        }
                    }
                }
                for (int b = 0; b < B; ++b) {
                    float gap[X09_C2_OUT];
                    for (int co = 0; co < X09_C2_OUT; ++co) {
                        float gs = 0.0f;
                        const float *pl = h2p + ((size_t)b * X09_C2_OUT + co) * PHW;
                        for (size_t i = 0; i < PHW; ++i) gs += pl[i];
                        gap[co] = gs / (float)PHW;
                    }
                    for (int cls = 0; cls < X09_NUM_CLASSES; ++cls) {
                        float acc = m->fc_b[cls];
                        for (int j = 0; j < X09_C2_OUT; ++j) acc += gap[j] * m->fc_w[cls * X09_C2_OUT + j];
                        logits_out[b * X09_NUM_CLASSES + cls] = acc;
                    }
                }
            }
            double t1 = now_ms();
            if (it >= req->warmup) {
                times[it - req->warmup] = t1 - t0;
                gpu_times[it - req->warmup] = (cb.GPUEndTime - cb.GPUStartTime) * 1000.0;
            }
        }
        (void)rp; (void)b_src; (void)b_fcw; (void)b_fcb; (void)b_out;
        out->median_ms = median_of(times, req->iters);
        out->p95_ms = p95_of(times, req->iters);
        out->gpu_median_ms = median_of(gpu_times, req->iters);
        out->throughput = (double)B / (out->median_ms / 1000.0);
        out->device_alloc_bytes = live - base_alloc;
        out->device_peak_bytes = peak - base_alloc;
        out->upload_bytes = req->resident ? 0 : (uint64_t)((size_t)B * 4 * HW * 4);
        out->readback_bytes = req->resident ? 0 : (uint64_t)((size_t)B * X09_C2_OUT * PHW * 4);
        free(stage_in); free(stage_out); free(times); free(gpu_times);
    }
    uint64_t after_alloc = ctx->device.currentAllocatedSize;
    out->device_reclaimed_delta = (int64_t)after_alloc - (int64_t)base_alloc;
    return X09_OK;
}

static int run_metal_stencil(
    MetalCtx *ctx, const float *src, size_t src_elems,
    int row_pitch, int col_step, int batch_stride,
    const X09Request *req, X09Receipt *out, float *dst) {
    const int B = req->batch, H = X09_STENCIL_H, W = X09_STENCIL_W;
    const size_t total = (size_t)B * H * W;
    const float r = (float)X09_STENCIL_R;
    GpuStencilParams sp = {
        (uint32_t)B, (uint32_t)H, (uint32_t)W,
        (uint32_t)row_pitch, (uint32_t)col_step, (uint32_t)batch_stride,
        1.0f - 20.0f * r / 6.0f, 4.0f * r / 6.0f, r / 6.0f
    };
    uint64_t base_alloc = ctx->device.currentAllocatedSize;
    uint64_t peak = base_alloc;
    @autoreleasepool {
        id<MTLBuffer> b_src = [ctx->device newBufferWithBytes:src length:src_elems * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_a = [ctx->device newBufferWithLength:total * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> b_b = [ctx->device newBufferWithLength:total * 4 options:MTLResourceStorageModePrivate];
        uint64_t live = ctx->device.currentAllocatedSize;
        if (live > peak) peak = live;

        int total_runs = req->warmup + req->iters;
        double *times = (double *)malloc((size_t)req->iters * sizeof(double));
        double *gpu_times = (double *)malloc((size_t)req->iters * sizeof(double));
        for (int it = 0; it < total_runs; ++it) {
            double t0 = now_ms();
            id<MTLBuffer> run_src = req->resident ? b_src : [ctx->device newBufferWithBytes:src length:src_elems * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> run_a = req->resident ? b_a : [ctx->device newBufferWithLength:total * 4 options:MTLResourceStorageModeShared];
            id<MTLCommandBuffer> cb = [ctx->queue commandBuffer];
            id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
            [enc setBuffer:run_src offset:0 atIndex:0];
            [enc setBuffer:run_a offset:0 atIndex:1];
            [enc setBytes:&sp length:sizeof(sp) atIndex:2];
            dispatch_1d(enc, ctx->pso_pack, (NSUInteger)total);
            for (int s = 0; s < X09_STENCIL_STEPS; ++s) {
                id<MTLBuffer> cur = (s % 2 == 0) ? run_a : b_b;
                id<MTLBuffer> nxt = (s % 2 == 0) ? b_b : run_a;
                [enc setBuffer:cur offset:0 atIndex:0];
                [enc setBuffer:nxt offset:0 atIndex:1];
                [enc setBytes:&sp length:sizeof(sp) atIndex:2];
                dispatch_1d(enc, ctx->pso_stencil, (NSUInteger)total);
            }
            [enc endEncoding];
            [cb commit];
            [cb waitUntilCompleted];
            if (cb.status != MTLCommandBufferStatusCompleted) {
                free(times); free(gpu_times);
                return X09_ERR_DEVICE;
            }
            if (!req->resident) {
                memcpy(dst, run_a.contents, total * 4);
            }
            double t1 = now_ms();
            if (it >= req->warmup) {
                times[it - req->warmup] = t1 - t0;
                gpu_times[it - req->warmup] = (cb.GPUEndTime - cb.GPUStartTime) * 1000.0;
            }
        }
        if (req->resident) memcpy(dst, b_a.contents, total * 4);
        out->median_ms = median_of(times, req->iters);
        out->p95_ms = p95_of(times, req->iters);
        out->gpu_median_ms = median_of(gpu_times, req->iters);
        out->throughput = ((double)total * X09_STENCIL_STEPS / 1.0e6) / (out->median_ms / 1000.0);
        out->device_alloc_bytes = live - base_alloc;
        out->device_peak_bytes = peak - base_alloc;
        out->upload_bytes = req->resident ? 0 : (uint64_t)(src_elems * 4);
        out->readback_bytes = req->resident ? 0 : (uint64_t)(total * 4);
        free(times); free(gpu_times);
    }
    uint64_t after_alloc = ctx->device.currentAllocatedSize;
    out->device_reclaimed_delta = (int64_t)after_alloc - (int64_t)base_alloc;
    return X09_OK;
}

static int run_mps_stencil(
    MetalCtx *ctx, const float *src, int row_pitch, int col_step, int batch_stride,
    const X09Request *req, X09Receipt *out, float *dst) {
    const int B = req->batch, H = X09_STENCIL_H, W = X09_STENCIL_W;
    const size_t HW = (size_t)H * W;
    const float r = (float)X09_STENCIL_R;
    const float corner = r / 6.0f, axial = 4.0f * r / 6.0f, center = 1.0f - 20.0f * r / 6.0f;
    const float k9[9] = { corner, axial, corner, axial, center, axial, corner, axial, corner };
    uint64_t base_alloc = ctx->device.currentAllocatedSize;
    uint64_t peak = base_alloc;
    @autoreleasepool {
        MPSImageConvolution *conv = [[MPSImageConvolution alloc] initWithDevice:ctx->device kernelWidth:3 kernelHeight:3 weights:k9];
        conv.edgeMode = MPSImageEdgeModeZero;
        MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR32Float width:W height:H mipmapped:NO];
        td.textureType = MTLTextureType2D;
        td.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
        td.storageMode = MTLStorageModeShared;

        NSMutableArray<id<MTLTexture>> *tex_a = [NSMutableArray arrayWithCapacity:(NSUInteger)B];
        NSMutableArray<id<MTLTexture>> *tex_b = [NSMutableArray arrayWithCapacity:(NSUInteger)B];
        float *packed = (float *)malloc(HW * sizeof(float));
        for (int b = 0; b < B; ++b) {
            id<MTLTexture> ta = [ctx->device newTextureWithDescriptor:td];
            id<MTLTexture> tb = [ctx->device newTextureWithDescriptor:td];
            const float *s = src + (size_t)b * batch_stride;
            for (int y = 0; y < H; ++y) {
                for (int x = 0; x < W; ++x) packed[(size_t)y * W + x] = s[(size_t)y * row_pitch + (size_t)x * col_step];
            }
            [ta replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:packed bytesPerRow:(NSUInteger)W * 4];
            [tex_a addObject:ta];
            [tex_b addObject:tb];
        }
        uint64_t live = ctx->device.currentAllocatedSize;
        if (live > peak) peak = live;

        int total_runs = req->warmup + req->iters;
        double *times = (double *)malloc((size_t)req->iters * sizeof(double));
        double *gpu_times = (double *)malloc((size_t)req->iters * sizeof(double));
        for (int it = 0; it < total_runs; ++it) {
            double t0 = now_ms();
            if (!req->resident || it == 0) {
                for (int b = 0; b < B; ++b) {
                    const float *s = src + (size_t)b * batch_stride;
                    for (int y = 0; y < H; ++y) {
                        for (int x = 0; x < W; ++x) packed[(size_t)y * W + x] = s[(size_t)y * row_pitch + (size_t)x * col_step];
                    }
                    [tex_a[(NSUInteger)b] replaceRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0 withBytes:packed bytesPerRow:(NSUInteger)W * 4];
                }
            }
            id<MTLCommandBuffer> cb = [ctx->queue commandBuffer];
            for (int s = 0; s < X09_STENCIL_STEPS; ++s) {
                NSArray<id<MTLTexture>> *cur = (s % 2 == 0) ? tex_a : tex_b;
                NSArray<id<MTLTexture>> *nxt = (s % 2 == 0) ? tex_b : tex_a;
                for (int b = 0; b < B; ++b) {
                    [conv encodeToCommandBuffer:cb sourceTexture:cur[(NSUInteger)b] destinationTexture:nxt[(NSUInteger)b]];
                }
            }
            [cb commit];
            [cb waitUntilCompleted];
            if (cb.status != MTLCommandBufferStatusCompleted) {
                free(packed); free(times); free(gpu_times);
                return X09_ERR_DEVICE;
            }
            if (!req->resident) {
                for (int b = 0; b < B; ++b) {
                    [tex_a[(NSUInteger)b] getBytes:dst + (size_t)b * HW bytesPerRow:(NSUInteger)W * 4 fromRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0];
                }
            }
            double t1 = now_ms();
            if (it >= req->warmup) {
                times[it - req->warmup] = t1 - t0;
                gpu_times[it - req->warmup] = (cb.GPUEndTime - cb.GPUStartTime) * 1000.0;
            }
        }
        if (req->resident) {
            for (int b = 0; b < B; ++b) {
                [tex_a[(NSUInteger)b] getBytes:dst + (size_t)b * HW bytesPerRow:(NSUInteger)W * 4 fromRegion:MTLRegionMake2D(0, 0, W, H) mipmapLevel:0];
            }
        }
        out->median_ms = median_of(times, req->iters);
        out->p95_ms = p95_of(times, req->iters);
        out->gpu_median_ms = median_of(gpu_times, req->iters);
        out->throughput = ((double)B * HW * X09_STENCIL_STEPS / 1.0e6) / (out->median_ms / 1000.0);
        out->device_alloc_bytes = live - base_alloc;
        out->device_peak_bytes = peak - base_alloc;
        out->upload_bytes = req->resident ? 0 : (uint64_t)((size_t)B * HW * 4);
        out->readback_bytes = req->resident ? 0 : (uint64_t)((size_t)B * HW * 4);
        free(packed); free(times); free(gpu_times);
    }
    uint64_t after_alloc = ctx->device.currentAllocatedSize;
    out->device_reclaimed_delta = (int64_t)after_alloc - (int64_t)base_alloc;
    return X09_OK;
}

static uint8_t *make_strided_images(const uint8_t *src, int batch, int row_stride, int batch_stride) {
    uint8_t *buf = (uint8_t *)malloc((size_t)batch * batch_stride);
    memset(buf, 0xfe, (size_t)batch * batch_stride); // sentinel byte 254 in padding
    for (int b = 0; b < batch; ++b) {
        for (int y = 0; y < X09_IMG_H; ++y) {
            memcpy(buf + (size_t)b * batch_stride + (size_t)y * row_stride,
                   src + ((size_t)b * X09_IMG_H + y) * X09_IMG_W * 3,
                   X09_IMG_W * 3);
        }
    }
    return buf;
}

static float *make_stencil_input(int batch, int strided, int *out_rp, int *out_cs, int *out_bs, size_t *out_elems) {
    const int H = X09_STENCIL_H, W = X09_STENCIL_W;
    int cs = strided ? X09_STENCIL_COL_STEP : 1;
    int rp = strided ? (W * cs + X09_STENCIL_PAD_COLS) : W;
    int bs = H * rp;
    size_t total = (size_t)batch * bs;
    float *buf = (float *)malloc(total * sizeof(float));
    for (size_t i = 0; i < total; ++i) buf[i] = X09_SENTINEL;
    for (int b = 0; b < batch; ++b) {
        int my = (b % 4) + 1;
        int mx = ((b / 4) % 4) + 1;
        double amp = 0.5 + 0.05 * (double)(b / 16);
        for (int y = 0; y < H; ++y) {
            for (int x = 0; x < W; ++x) {
                double v = amp * sin((double)my * M_PI * (double)(y + 1) / (double)(H + 1))
                               * sin((double)mx * M_PI * (double)(x + 1) / (double)(W + 1));
                buf[(size_t)b * bs + (size_t)y * rp + (size_t)x * cs] = (float)v;
            }
        }
    }
    *out_rp = rp; *out_cs = cs; *out_bs = bs; *out_elems = total;
    return buf;
}

static double *make_stencil_input_f64(int batch) {
    const int H = X09_STENCIL_H, W = X09_STENCIL_W;
    size_t total = (size_t)batch * H * W;
    double *buf = (double *)malloc(total * sizeof(double));
    for (int b = 0; b < batch; ++b) {
        int my = (b % 4) + 1;
        int mx = ((b / 4) % 4) + 1;
        double amp = 0.5 + 0.05 * (double)(b / 16);
        for (int y = 0; y < H; ++y) {
            for (int x = 0; x < W; ++x) {
                buf[((size_t)b * H + y) * W + x] =
                    amp * sin((double)my * M_PI * (double)(y + 1) / (double)(H + 1))
                        * sin((double)mx * M_PI * (double)(x + 1) / (double)(W + 1));
            }
        }
    }
    return buf;
}

static const char *route_name(X09Route r) {
    switch (r) {
        case X09_ROUTE_SCALAR_F32: return "scalar_f32";
        case X09_ROUTE_SCALAR_F64: return "scalar_f64";
        case X09_ROUTE_SIMD_NEON: return "simd_neon";
        case X09_ROUTE_VENDOR_ACCELERATE: return "vendor_accelerate";
        case X09_ROUTE_GPU_METAL: return "gpu_metal";
        case X09_ROUTE_VENDOR_MPS: return "vendor_mps";
    }
    return "unknown";
}

static int x09_run_one(
    MetalCtx *mctx, const uint8_t *img_all, const X09CnnModel *model,
    const X09Request *req, X09Receipt *out, float *out_f32, double *out_f64) {
    memset(out, 0, sizeof(*out));
    if (req->force_f64 && (req->route == X09_ROUTE_GPU_METAL || req->route == X09_ROUTE_VENDOR_MPS)) {
        return X09_ERR_INVALID_PRECISION;
    }
    if (req->disable_vendor && (req->route == X09_ROUTE_VENDOR_ACCELERATE || req->route == X09_ROUTE_VENDOR_MPS)) {
        return X09_ERR_ROUTE_UNAVAILABLE;
    }
    out->route_used = req->route;
    int B = req->batch;
    if (req->workload == X09_WORK_CNN) {
        int rs = req->strided ? (X09_IMG_W + X09_IMG_STRIDE_PAD_PX) * 3 : X09_IMG_W * 3;
        int bs = X09_IMG_H * rs;
        uint8_t *img_buf = req->strided ? make_strided_images(img_all, B, rs, bs) : NULL;
        const uint8_t *use_img = img_buf ? img_buf : img_all;
        size_t img_bytes = (size_t)B * bs;
        int rc = X09_OK;
        if (req->route == X09_ROUTE_GPU_METAL) {
            rc = run_metal_cnn(mctx, use_img, img_bytes, rs, bs, model, req, out, out_f32);
        } else if (req->route == X09_ROUTE_VENDOR_MPS) {
            rc = run_mps_cnn(mctx, use_img, img_bytes, rs, bs, model, req, out, out_f32);
        } else {
            double *times = (double *)malloc((size_t)req->iters * sizeof(double));
            for (int it = 0; it < req->warmup + req->iters; ++it) {
                double t0 = now_ms();
                if (req->route == X09_ROUTE_SCALAR_F32) x09_scalar_cnn_f32(use_img, B, rs, bs, model, out_f32);
                else if (req->route == X09_ROUTE_SCALAR_F64) x09_scalar_cnn_f64(use_img, B, rs, bs, model, out_f64);
                else if (req->route == X09_ROUTE_SIMD_NEON) x09_neon_cnn_f32(use_img, B, rs, bs, model, out_f32);
                else if (req->route == X09_ROUTE_VENDOR_ACCELERATE) accel_cnn_f32(use_img, B, rs, bs, model, out_f32);
                double t1 = now_ms();
                if (it >= req->warmup) times[it - req->warmup] = t1 - t0;
            }
            out->median_ms = median_of(times, req->iters);
            out->p95_ms = p95_of(times, req->iters);
            out->throughput = (double)B / (out->median_ms / 1000.0);
            out->upload_bytes = req->resident ? 0 : (uint64_t)img_bytes;
            out->readback_bytes = req->resident ? 0 : (uint64_t)(B * X09_NUM_CLASSES * 4);
            free(times);
        }
        if (img_buf) free(img_buf);
        if (rc == X09_OK) {
            if (req->route == X09_ROUTE_SCALAR_F64) sha256_hex_buf(out_f64, (size_t)B * X09_NUM_CLASSES * 8, out->output_sha256);
            else sha256_hex_buf(out_f32, (size_t)B * X09_NUM_CLASSES * 4, out->output_sha256);
        }
        return rc;
    }

    int rp = 0, cs = 0, bs = 0;
    size_t src_elems = 0;
    size_t total = (size_t)B * X09_STENCIL_H * X09_STENCIL_W;
    float *src_f32 = NULL;
    double *src_f64 = NULL;
    int rc = X09_OK;
    if (req->route == X09_ROUTE_SCALAR_F64) {
        src_f64 = make_stencil_input_f64(B);
        double *scratch = (double *)malloc(total * sizeof(double));
        double *times = (double *)malloc((size_t)req->iters * sizeof(double));
        for (int it = 0; it < req->warmup + req->iters; ++it) {
            double t0 = now_ms();
            x09_scalar_stencil_f64(src_f64, B, X09_STENCIL_H, X09_STENCIL_W, X09_STENCIL_W, 1, X09_STENCIL_H * X09_STENCIL_W, X09_STENCIL_R, X09_STENCIL_STEPS, out_f64, scratch);
            double t1 = now_ms();
            if (it >= req->warmup) times[it - req->warmup] = t1 - t0;
        }
        out->median_ms = median_of(times, req->iters);
        out->p95_ms = p95_of(times, req->iters);
        out->throughput = ((double)total * X09_STENCIL_STEPS / 1.0e6) / (out->median_ms / 1000.0);
        sha256_hex_buf(out_f64, total * 8, out->output_sha256);
        free(times); free(scratch); free(src_f64);
        return X09_OK;
    }
    src_f32 = make_stencil_input(B, req->strided, &rp, &cs, &bs, &src_elems);
    if (req->route == X09_ROUTE_GPU_METAL) {
        rc = run_metal_stencil(mctx, src_f32, src_elems, rp, cs, bs, req, out, out_f32);
    } else if (req->route == X09_ROUTE_VENDOR_MPS) {
        rc = run_mps_stencil(mctx, src_f32, rp, cs, bs, req, out, out_f32);
    } else {
        float *scratch = (float *)malloc(total * sizeof(float));
        double *times = (double *)malloc((size_t)req->iters * sizeof(double));
        for (int it = 0; it < req->warmup + req->iters; ++it) {
            double t0 = now_ms();
            if (req->route == X09_ROUTE_SCALAR_F32) x09_scalar_stencil_f32(src_f32, B, X09_STENCIL_H, X09_STENCIL_W, rp, cs, bs, (float)X09_STENCIL_R, X09_STENCIL_STEPS, out_f32, scratch);
            else if (req->route == X09_ROUTE_SIMD_NEON) x09_neon_stencil_f32(src_f32, B, X09_STENCIL_H, X09_STENCIL_W, rp, cs, bs, (float)X09_STENCIL_R, X09_STENCIL_STEPS, out_f32, scratch);
            else if (req->route == X09_ROUTE_VENDOR_ACCELERATE) accel_stencil_f32(src_f32, B, X09_STENCIL_H, X09_STENCIL_W, rp, cs, bs, (float)X09_STENCIL_R, X09_STENCIL_STEPS, out_f32, scratch);
            double t1 = now_ms();
            if (it >= req->warmup) times[it - req->warmup] = t1 - t0;
        }
        out->median_ms = median_of(times, req->iters);
        out->p95_ms = p95_of(times, req->iters);
        out->throughput = ((double)total * X09_STENCIL_STEPS / 1.0e6) / (out->median_ms / 1000.0);
        out->upload_bytes = req->resident ? 0 : (uint64_t)(src_elems * 4);
        out->readback_bytes = req->resident ? 0 : (uint64_t)(total * 4);
        free(times); free(scratch);
    }
    free(src_f32);
    if (rc == X09_OK) sha256_hex_buf(out_f32, total * 4, out->output_sha256);
    return rc;
}

static void emit_mismatch_envelope(MetalCtx *ctx, const uint8_t *img_all, const X09CnnModel *m, const char *out_path) {
    // Reproduce an intermediate mismatch at CNN stage 1 (odd-tile checkpoint of 64+1=65? No, exact 1024+1=1025 slice or 8192 lanes with [64,1,1] wg)
    const int lanes = 8192; // 1 * 8 * 32 * 32 conv1 output lanes
    const size_t bytes = (size_t)lanes * 4;
    float *x = (float *)malloc(3 * X09_IMG_H * X09_IMG_W * sizeof(float));
    float *ref_h1 = (float *)malloc(bytes);
    float *gpu_h1 = (float *)malloc(bytes);
    x09_scalar_preprocess_nhwc_u8_to_nchw_f32(img_all, 1, X09_IMG_H, X09_IMG_W, X09_IMG_W * 3, X09_IMG_H * X09_IMG_W * 3, m->mean, m->std, x);
    x09_scalar_cnn_conv1_relu_f32(x, 1, m, ref_h1);

    // Run Metal 4 with wrong strided pitch (X09_IMG_W*3 + 3) to reproduce a realistic layout-stride intermediate mismatch!
    id<MTLBuffer> b_src = [ctx->device newBufferWithBytes:img_all length:X09_IMG_H * X09_IMG_W * 3 options:MTLResourceStorageModeShared];
    id<MTLBuffer> b_x = [ctx->device newBufferWithLength:3 * X09_IMG_H * X09_IMG_W * 4 options:MTLResourceStorageModePrivate];
    id<MTLBuffer> b_h1 = [ctx->device newBufferWithLength:bytes options:MTLResourceStorageModeShared];
    id<MTLBuffer> b_c1w = [ctx->device newBufferWithBytes:m->c1_w length:X09_C1_OUT * 27 * 4 options:MTLResourceStorageModeShared];
    id<MTLBuffer> b_c1b = [ctx->device newBufferWithBytes:m->c1_b length:X09_C1_OUT * 4 options:MTLResourceStorageModeShared];
    GpuPrepParams pp = { 1u, X09_IMG_H, X09_IMG_W, X09_IMG_W * 3u + 3u, X09_IMG_H * X09_IMG_W * 3u, {0u, 0u, 0u},
                         {m->mean[0], m->mean[1], m->mean[2], 0.0f}, {m->std[0], m->std[1], m->std[2], 0.0f} };
    GpuConvParams cp = { 1u, 3u, X09_C1_OUT, X09_IMG_H, X09_IMG_W, 0u };
    id<MTLCommandBuffer> cb = [ctx->queue commandBuffer];
    id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
    [enc setBuffer:b_src offset:0 atIndex:0];
    [enc setBuffer:b_x offset:0 atIndex:1];
    [enc setBytes:&pp length:sizeof(pp) atIndex:2];
    dispatch_1d(enc, ctx->pso_prep, X09_IMG_H * X09_IMG_W);
    [enc setBuffer:b_x offset:0 atIndex:0];
    [enc setBuffer:b_c1w offset:0 atIndex:1];
    [enc setBuffer:b_c1b offset:0 atIndex:2];
    [enc setBuffer:b_h1 offset:0 atIndex:3];
    [enc setBytes:&cp length:sizeof(cp) atIndex:4];
    dispatch_1d(enc, ctx->pso_conv, (NSUInteger)lanes);
    [enc endEncoding];
    [cb commit];
    [cb waitUntilCompleted];
    memcpy(gpu_h1, b_h1.contents, bytes);
    uint64_t gpu_ns = (uint64_t)((cb.GPUEndTime - cb.GPUStartTime) * 1.0e9);

    int first_lane = -1;
    uint32_t exp_bits = 0, obs_bits = 0;
    double abs_err = 0.0;
    for (int i = 0; i < lanes; ++i) {
        if (fabsf(gpu_h1[i] - ref_h1[i]) > 1.0e-5f) {
            first_lane = i;
            memcpy(&exp_bits, &ref_h1[i], 4);
            memcpy(&obs_bits, &gpu_h1[i], 4);
            abs_err = fabs((double)gpu_h1[i] - (double)ref_h1[i]);
            break;
        }
    }

    char ref_sha[65], obs_sha[65];
    sha256_hex_buf(ref_h1, 64 * 4, ref_sha);
    sha256_hex_buf(gpu_h1, 64 * 4, obs_sha);
    char *ref_hex = (char *)malloc(64 * 4 * 2 + 1);
    char *obs_hex = (char *)malloc(64 * 4 * 2 + 1);
    bytes_to_hex((const uint8_t *)ref_h1, 64 * 4, ref_hex);
    bytes_to_hex((const uint8_t *)gpu_h1, 64 * 4, obs_hex);

    // Emit raw JSON payload for Python to canonicalize & SHA-256 sign into SLMDEVR1
    NSDictionary *raw = @{
        @"device_name": ctx->device.name ?: @"Apple GPU",
        @"gpu_ns": @(gpu_ns),
        @"total_lanes": @(lanes),
        @"first_divergent_lane": @(first_lane),
        @"expected_bits": [NSString stringWithFormat:@"0x%08x", exp_bits],
        @"observed_bits": [NSString stringWithFormat:@"0x%08x", obs_bits],
        @"abs_err": @(abs_err),
        @"sample_lane_count": @(64),
        @"ref_sha256": [NSString stringWithUTF8String:ref_sha],
        @"ref_bytes_hex": [NSString stringWithUTF8String:ref_hex],
        @"obs_sha256": [NSString stringWithUTF8String:obs_sha],
        @"obs_bytes_hex": [NSString stringWithUTF8String:obs_hex],
    };
    NSData *jd = [NSJSONSerialization dataWithJSONObject:raw options:NSJSONWritingPrettyPrinted error:nil];
    [jd writeToFile:[NSString stringWithUTF8String:out_path] atomically:YES];
    free(x); free(ref_h1); free(gpu_h1); free(ref_hex); free(obs_hex);
}

int main(int argc, char **argv) {
    const char *fix_dir = "bench/v010/x09/fixtures";
    const char *dump_dir = NULL;
    const char *mismatch_path = NULL;
    int force_route = -1, disable_vendor = 0, force_f64 = 0, reclaim_cycles = 50;
    for (int i = 1; i < argc; ++i) {
        if (strcmp(argv[i], "--fixtures") == 0 && i + 1 < argc) fix_dir = argv[++i];
        else if (strcmp(argv[i], "--dump-dir") == 0 && i + 1 < argc) dump_dir = argv[++i];
        else if (strcmp(argv[i], "--emit-mismatch") == 0 && i + 1 < argc) mismatch_path = argv[++i];
        else if (strcmp(argv[i], "--disable-vendor") == 0) disable_vendor = 1;
        else if (strcmp(argv[i], "--precision") == 0 && i + 1 < argc && strcmp(argv[++i], "f64") == 0) force_f64 = 1;
        else if (strcmp(argv[i], "--force-route") == 0 && i + 1 < argc) {
            const char *rn = argv[++i];
            if (strcmp(rn, "vendor_mps") == 0) force_route = X09_ROUTE_VENDOR_MPS;
            else if (strcmp(rn, "vendor_accelerate") == 0) force_route = X09_ROUTE_VENDOR_ACCELERATE;
            else if (strcmp(rn, "gpu_metal") == 0) force_route = X09_ROUTE_GPU_METAL;
            else force_route = X09_ROUTE_SCALAR_F32;
        }
    }

    char img_path[512], wt_path[512];
    snprintf(img_path, sizeof(img_path), "%s/image_batch32_rgb_32x32.bin", fix_dir);
    snprintf(wt_path, sizeof(wt_path), "%s/cnn_weights_f32.bin", fix_dir);
    size_t img_len = 0, wt_len = 0;
    uint8_t *img_all = read_file_all(img_path, &img_len);
    float *wt_all = (float *)read_file_all(wt_path, &wt_len);
    if (!img_all || !wt_all || img_len != 32u * 32u * 32u * 3u || wt_len != X09_WEIGHTS_F32_COUNT * 4u) {
        fprintf(stderr, "fixture load failed\n");
        return 2;
    }

    X09CnnModel model = {
        {0.485f, 0.456f, 0.406f},
        {0.229f, 0.224f, 0.225f},
        wt_all,
        wt_all + 216,
        wt_all + 224,
        wt_all + 1376,
        wt_all + 1392,
        wt_all + 1456
    };

    MetalCtx mctx = {0};
    int metal_ok = (init_metal(&mctx, 0) == X09_OK);

    if (force_route >= 0) {
        X09Request req = { (X09Route)force_route, X09_WORK_CNN, 1, 0, 1, 0, 1, disable_vendor, force_f64 };
        X09Receipt rec;
        float out_f[4];
        double out_d[4];
        int rc = x09_run_one(&mctx, img_all, &model, &req, &rec, out_f, out_d);
        free(img_all); free(wt_all);
        return rc;
    }

    if (mismatch_path) {
        if (!metal_ok) { free(img_all); free(wt_all); return X09_ERR_ROUTE_UNAVAILABLE; }
        emit_mismatch_envelope(&mctx, img_all, &model, mismatch_path);
        free(img_all); free(wt_all);
        return 0;
    }

    uint64_t rss_before = current_rss_bytes();
    uint64_t dev_before = metal_ok ? mctx.device.currentAllocatedSize : 0;

    printf("{\n  \"device\": \"%s\",\n  \"metal_available\": %s,\n  \"runs\": [\n",
           metal_ok ? mctx.device.name.UTF8String : "none", metal_ok ? "true" : "false");

    const X09Route routes[] = {
        X09_ROUTE_SCALAR_F64, X09_ROUTE_SCALAR_F32, X09_ROUTE_SIMD_NEON,
        X09_ROUTE_VENDOR_ACCELERATE, X09_ROUTE_GPU_METAL, X09_ROUTE_VENDOR_MPS
    };
    const int batches[] = {1, 32};
    int first = 1;
    size_t max_out = 32u * X09_STENCIL_H * X09_STENCIL_W;
    float *out_f32 = (float *)malloc(max_out * sizeof(float));
    double *out_f64 = (double *)malloc(max_out * sizeof(double));

    for (int wi = 0; wi < 2; ++wi) {
        X09Workload wl = (wi == 0) ? X09_WORK_CNN : X09_WORK_STENCIL;
        for (int bi = 0; bi < 2; ++bi) {
            int batch = batches[bi];
            for (int si = 0; si < 2; ++si) {
                for (int ri_mode = 0; ri_mode < 2; ++ri_mode) {
                    for (int rti = 0; rti < 6; ++rti) {
                        X09Route rt = routes[rti];
                        if ((rt == X09_ROUTE_GPU_METAL || rt == X09_ROUTE_VENDOR_MPS) && !metal_ok) continue;
                        if (rt == X09_ROUTE_SCALAR_F64 && (si == 1 || ri_mode == 1)) continue;
                        X09Request req = { rt, wl, batch, si, ri_mode, 2, (rt == X09_ROUTE_SCALAR_F64 && wl == X09_WORK_STENCIL && batch == 32) ? 3 : 7, 0, 0 };
                        X09Receipt rec;
                        int rc = x09_run_one(&mctx, img_all, &model, &req, &rec, out_f32, out_f64);
                        if (rc != X09_OK) continue;
                        if (dump_dir && ri_mode == 0 && si == 0 && batch == 32) {
                            char dp[512];
                            snprintf(dp, sizeof(dp), "%s/%s_%s_b32.%s", dump_dir,
                                     wl == X09_WORK_CNN ? "cnn" : "stencil",
                                     route_name(rt),
                                     rt == X09_ROUTE_SCALAR_F64 ? "f64" : "f32");
                            FILE *df = fopen(dp, "wb");
                            if (df) {
                                size_t cnt = (wl == X09_WORK_CNN) ? (size_t)batch * X09_NUM_CLASSES : (size_t)batch * X09_STENCIL_H * X09_STENCIL_W;
                                if (rt == X09_ROUTE_SCALAR_F64) fwrite(out_f64, 8, cnt, df);
                                else fwrite(out_f32, 4, cnt, df);
                                fclose(df);
                            }
                        }
                        printf("%s    {\"workload\":\"%s\",\"route\":\"%s\",\"batch\":%d,\"strided\":%s,\"resident\":%s,"
                               "\"median_ms\":%.4f,\"p95_ms\":%.4f,\"gpu_median_ms\":%.4f,\"throughput\":%.4f,"
                               "\"device_alloc_bytes\":%llu,\"device_peak_bytes\":%llu,\"device_reclaimed_delta\":%lld,"
                               "\"upload_bytes\":%llu,\"readback_bytes\":%llu,\"sha256\":\"%s\"}",
                               first ? "" : ",\n",
                               wl == X09_WORK_CNN ? "cnn" : "stencil",
                               route_name(rt), batch,
                               si ? "true" : "false", ri_mode ? "true" : "false",
                               rec.median_ms, rec.p95_ms, rec.gpu_median_ms, rec.throughput,
                               (unsigned long long)rec.device_alloc_bytes,
                               (unsigned long long)rec.device_peak_bytes,
                               (long long)rec.device_reclaimed_delta,
                               (unsigned long long)rec.upload_bytes,
                               (unsigned long long)rec.readback_bytes,
                               rec.output_sha256);
                        first = 0;
                    }
                }
            }
        }
    }

    // 50-cycle device memory reclamation check (upload -> execute -> readback -> release)
    int64_t reclaim_delta_metal = 0, reclaim_delta_mps = 0;
    if (metal_ok) {
        uint64_t r0 = mctx.device.currentAllocatedSize;
        for (int c = 0; c < reclaim_cycles; ++c) {
            X09Request req = { X09_ROUTE_GPU_METAL, X09_WORK_STENCIL, 1, 0, 0, 0, 1, 0, 0 };
            X09Receipt rec;
            (void)x09_run_one(&mctx, img_all, &model, &req, &rec, out_f32, out_f64);
        }
        reclaim_delta_metal = (int64_t)mctx.device.currentAllocatedSize - (int64_t)r0;

        r0 = mctx.device.currentAllocatedSize;
        for (int c = 0; c < reclaim_cycles; ++c) {
            X09Request req = { X09_ROUTE_VENDOR_MPS, X09_WORK_CNN, 1, 0, 0, 0, 1, 0, 0 };
            X09Receipt rec;
            (void)x09_run_one(&mctx, img_all, &model, &req, &rec, out_f32, out_f64);
        }
        reclaim_delta_mps = (int64_t)mctx.device.currentAllocatedSize - (int64_t)r0;
    }
    uint64_t dev_after = metal_ok ? mctx.device.currentAllocatedSize : 0;
    uint64_t rss_after = current_rss_bytes();
    printf("\n  ],\n  \"reclaim\": {\"cycles\":%d,\"metal_delta_bytes\":%lld,\"mps_delta_bytes\":%lld,"
           "\"dev_total_delta_bytes\":%lld,\"rss_before_bytes\":%llu,\"rss_after_bytes\":%llu}\n}\n",
           reclaim_cycles,
           (long long)reclaim_delta_metal,
           (long long)reclaim_delta_mps,
           (long long)((int64_t)dev_after - (int64_t)dev_before),
           (unsigned long long)rss_before,
           (unsigned long long)rss_after);

    free(out_f32); free(out_f64); free(img_all); free(wt_all);
    return 0;
}
