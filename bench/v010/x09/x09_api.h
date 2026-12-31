#ifndef X09_API_H
#define X09_API_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum {
    X09_ROUTE_SCALAR_F32 = 0,
    X09_ROUTE_SCALAR_F64 = 1,
    X09_ROUTE_SIMD_NEON = 2,
    X09_ROUTE_VENDOR_ACCELERATE = 3,
    X09_ROUTE_GPU_METAL = 4,
    X09_ROUTE_VENDOR_MPS = 5
} X09Route;

typedef enum {
    X09_WORK_CNN = 0,
    X09_WORK_STENCIL = 1
} X09Workload;

typedef struct {
    X09Route route;
    X09Workload workload;
    int batch;
    int strided;
    int resident;
    int warmup;
    int iters;
    int disable_vendor;
    int force_f64;
} X09Request;

typedef struct {
    X09Route route_used;
    double median_ms;
    double p95_ms;
    double gpu_median_ms;
    double throughput;
    uint64_t device_alloc_bytes;
    uint64_t device_peak_bytes;
    int64_t device_reclaimed_delta;
    uint64_t upload_bytes;
    uint64_t readback_bytes;
    char output_sha256[65];
} X09Receipt;

enum {
    X09_OK = 0,
    X09_ERR_INVALID_ARG = 1,
    X09_ERR_ROUTE_UNAVAILABLE = 2,
    X09_ERR_INVALID_PRECISION = 3,
    X09_ERR_DEVICE = 4
};

#define X09_IMG_H 32
#define X09_IMG_W 32
#define X09_IMG_C 3
#define X09_IMG_STRIDE_PAD_PX 8
#define X09_C1_OUT 8
#define X09_C2_OUT 16
#define X09_NUM_CLASSES 4
#define X09_WEIGHTS_F32_COUNT 1460

#define X09_STENCIL_H 256
#define X09_STENCIL_W 256
#define X09_STENCIL_R 0.08
#define X09_STENCIL_STEPS 16
#define X09_STENCIL_PAD_COLS 32
#define X09_STENCIL_COL_STEP 2
#define X09_SENTINEL (-777.0f)

typedef struct {
    float mean[3];
    float std[3];
    const float *c1_w;
    const float *c1_b;
    const float *c2_w;
    const float *c2_b;
    const float *fc_w;
    const float *fc_b;
} X09CnnModel;

/* Strict IEEE-754 scalar references (FP32 and FP64). */
void x09_scalar_preprocess_nhwc_u8_to_nchw_f32(
    const uint8_t *src, int batch, int h, int w,
    int row_stride_bytes, int batch_stride_bytes,
    const float mean[3], const float std[3], float *dst);

void x09_scalar_cnn_conv1_relu_f32(
    const float *x, int batch, const X09CnnModel *m, float *h1_out);

void x09_scalar_cnn_f32(
    const uint8_t *img_u8, int batch, int row_stride_bytes, int batch_stride_bytes,
    const X09CnnModel *m, float *logits_out);

void x09_scalar_cnn_f64(
    const uint8_t *img_u8, int batch, int row_stride_bytes, int batch_stride_bytes,
    const X09CnnModel *m, double *logits_out);

void x09_scalar_stencil_f32(
    const float *src, int batch, int h, int w,
    int row_pitch, int col_step, int batch_stride,
    float r, int steps, float *dst, float *scratch);

void x09_scalar_stencil_f64(
    const double *src, int batch, int h, int w,
    int row_pitch, int col_step, int batch_stride,
    double r, int steps, double *dst, double *scratch);

/* Tuned ARM64 NEON implementations. */
void x09_neon_cnn_f32(
    const uint8_t *img_u8, int batch, int row_stride_bytes, int batch_stride_bytes,
    const X09CnnModel *m, float *logits_out);

void x09_neon_stencil_f32(
    const float *src, int batch, int h, int w,
    int row_pitch, int col_step, int batch_stride,
    float r, int steps, float *dst, float *scratch);

#ifdef __cplusplus
}
#endif

#endif
