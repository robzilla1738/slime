// Direct native host bridge linking compiled Slime `libbridge.a` (from
// `bridge.slime --lib --target native --release`) with live Metal GPU GEMM dispatch.
// Calls Slime `@export` functions to populate A/B and verify every Metal GEMM output
// element against Slime's Neumaier-compensated FP64 reference.

#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

extern float slime_tensor_gemm_init_a(uint32_t idx);
extern float slime_tensor_gemm_init_b(uint32_t idx);
extern double slime_tensor_gemm_ref_f64(uint32_t row, uint32_t col, uint32_t n, uint32_t k);
extern int32_t slime_tensor_gemm_verify_f32(uint32_t row, uint32_t col, uint32_t n, uint32_t k, float got, double tol);

static NSString *const kGemmMSL =
    @"#include <metal_stdlib>\n"
     "using namespace metal;\n"
     "#pragma clang fp contract(off)\n"
     "struct GemmDims { uint M; uint N; uint K; };\n"
     "kernel void gemm_f32_naive(\n"
     "    device const float *A [[buffer(0)]],\n"
     "    device const float *B [[buffer(1)]],\n"
     "    device float *C [[buffer(2)]],\n"
     "    constant GemmDims &d [[buffer(3)]],\n"
     "    uint2 gid [[thread_position_in_grid]]) {\n"
     "    if (gid.x >= d.N || gid.y >= d.M) return;\n"
     "    float acc = 0.0f;\n"
     "    for (uint k = 0; k < d.K; ++k) {\n"
     "        acc = acc + A[gid.y * d.K + k] * B[k * d.N + gid.x];\n"
     "    }\n"
     "    C[gid.y * d.N + gid.x] = acc;\n"
     "}\n";

typedef struct {
    uint32_t M, N, K;
} GemmDims;

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec / 1.0e6;
}

static int cmp_double(const void *a, const void *b) {
    double da = *(const double *)a;
    double db = *(const double *)b;
    return (da > db) - (da < db);
}

static int run_shape(
    id<MTLDevice> dev,
    id<MTLCommandQueue> q,
    id<MTLComputePipelineState> pso,
    uint32_t M,
    uint32_t N,
    uint32_t K,
    double tol,
    double *out_med_ms,
    double *out_max_abs,
    double *out_l2_rel,
    uint32_t *out_failures
) {
    size_t szA = (size_t)M * (size_t)K * sizeof(float);
    size_t szB = (size_t)K * (size_t)N * sizeof(float);
    size_t szC = (size_t)M * (size_t)N * sizeof(float);
    id<MTLBuffer> bufA = [dev newBufferWithLength:szA options:MTLResourceStorageModeShared];
    id<MTLBuffer> bufB = [dev newBufferWithLength:szB options:MTLResourceStorageModeShared];
    id<MTLBuffer> bufC = [dev newBufferWithLength:szC options:MTLResourceStorageModeShared];
    if (!bufA || !bufB || !bufC) return 1;

    float *A = (float *)bufA.contents;
    float *B = (float *)bufB.contents;
    float *C = (float *)bufC.contents;
    for (uint32_t i = 0; i < M * K; i++) A[i] = slime_tensor_gemm_init_a(i);
    for (uint32_t i = 0; i < K * N; i++) B[i] = slime_tensor_gemm_init_b(i);
    GemmDims dims = {M, N, K};
    MTLSize tg = MTLSizeMake(16, 16, 1);
    MTLSize grid = MTLSizeMake(N, M, 1);

    for (int w = 0; w < 5; w++) {
        @autoreleasepool {
            id<MTLCommandBuffer> cb = [q commandBuffer];
            id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
            [enc setComputePipelineState:pso];
            [enc setBuffer:bufA offset:0 atIndex:0];
            [enc setBuffer:bufB offset:0 atIndex:1];
            [enc setBuffer:bufC offset:0 atIndex:2];
            [enc setBytes:&dims length:sizeof(dims) atIndex:3];
            [enc dispatchThreads:grid threadsPerThreadgroup:tg];
            [enc endEncoding];
            [cb commit];
            [cb waitUntilCompleted];
            if (cb.status != MTLCommandBufferStatusCompleted) return 2;
        }
    }

    const int iters = 20;
    double times[20];
    for (int it = 0; it < iters; it++) {
        @autoreleasepool {
            double t0 = now_ms();
            id<MTLCommandBuffer> cb = [q commandBuffer];
            id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
            [enc setComputePipelineState:pso];
            [enc setBuffer:bufA offset:0 atIndex:0];
            [enc setBuffer:bufB offset:0 atIndex:1];
            [enc setBuffer:bufC offset:0 atIndex:2];
            [enc setBytes:&dims length:sizeof(dims) atIndex:3];
            [enc dispatchThreads:grid threadsPerThreadgroup:tg];
            [enc endEncoding];
            [cb commit];
            [cb waitUntilCompleted];
            times[it] = now_ms() - t0;
            if (cb.status != MTLCommandBufferStatusCompleted) return 3;
        }
    }
    qsort(times, (size_t)iters, sizeof(double), cmp_double);
    *out_med_ms = times[iters / 2];

    double max_abs = 0.0;
    double sum_sq_err = 0.0;
    double sum_sq_ref = 0.0;
    uint32_t fails = 0;
    for (uint32_t r = 0; r < M; r++) {
        for (uint32_t c = 0; c < N; c++) {
            float got = C[r * N + c];
            double ref = slime_tensor_gemm_ref_f64(r, c, N, K);
            double diff = fabs((double)got - ref);
            if (diff > max_abs) max_abs = diff;
            sum_sq_err += diff * diff;
            sum_sq_ref += ref * ref;
            if (slime_tensor_gemm_verify_f32(r, c, N, K, got, tol) != 1) {
                fails++;
            }
        }
    }
    *out_max_abs = max_abs;
    *out_l2_rel = sum_sq_ref > 0.0 ? sqrt(sum_sq_err / sum_sq_ref) : sqrt(sum_sq_err);
    *out_failures = fails;
    return fails == 0 ? 0 : 4;
}

int main(void) {
    @autoreleasepool {
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) {
            fprintf(stderr, "No Metal device available\n");
            return 10;
        }
        id<MTLCommandQueue> q = [dev newCommandQueue];
        MTLCompileOptions *opts = [[MTLCompileOptions alloc] init];
        if (@available(macOS 15.0, *)) {
            opts.mathMode = MTLMathModeSafe;
            opts.mathFloatingPointFunctions = MTLMathFloatingPointFunctionsPrecise;
        }
        NSError *err = nil;
        id<MTLLibrary> lib = [dev newLibraryWithSource:kGemmMSL options:opts error:&err];
        if (!lib || err) {
            fprintf(stderr, "MSL compile error: %s\n",
                    err ? [[err localizedDescription] UTF8String] : "nil");
            return 11;
        }
        id<MTLFunction> fn = [lib newFunctionWithName:@"gemm_f32_naive"];
        id<MTLComputePipelineState> pso = [dev newComputePipelineStateWithFunction:fn error:&err];
        if (!pso || err) {
            fprintf(stderr, "PSO error: %s\n",
                    err ? [[err localizedDescription] UTF8String] : "nil");
            return 12;
        }

        double m1 = 0, ma1 = 0, l1 = 0; uint32_t f1 = 0;
        double m2 = 0, ma2 = 0, l2 = 0; uint32_t f2 = 0;
        int rc1 = run_shape(dev, q, pso, 128, 128, 128, 1.0e-5, &m1, &ma1, &l1, &f1);
        int rc2 = run_shape(dev, q, pso, 37, 41, 53, 1.0e-5, &m2, &ma2, &l2, &f2);
        printf("{\"device\":\"%s\",\"shapes\":["
               "{\"m\":128,\"n\":128,\"k\":128,\"median_ms\":%.5f,\"max_abs_err\":%.9g,\"l2_rel\":%.9g,\"slime_verify_failures\":%u},"
               "{\"m\":37,\"n\":41,\"k\":53,\"median_ms\":%.5f,\"max_abs_err\":%.9g,\"l2_rel\":%.9g,\"slime_verify_failures\":%u}]}\n",
               [[dev name] UTF8String], m1, ma1, l1, f1, m2, ma2, l2, f2);
        if (rc1 != 0 || rc2 != 0) return 13;
    }
    return 0;
}
