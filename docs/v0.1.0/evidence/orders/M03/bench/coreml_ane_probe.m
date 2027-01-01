// Live CoreML MLModel inference probe on Apple Silicon (M03).
// Loads a compiled .mlmodelc Linear+ReLU model using MLComputeUnitsAll (ANE/GPU/CPU)
// and MLComputeUnitsCPUOnly, checks numerical parity against Slime's
// `imported_linear_relu_forward` (W=[[1,2],[-3,4]], b=[0.5,-3.0], x=[2,1] -> [4.5,0.0]),
// and optionally benchmarks a larger 256->256 Linear+ReLU model.
//
// Note: CoreML's public Objective-C API does not expose which physical unit
// (Neural Engine vs GPU vs CPU) actually executed a given prediction, so this
// probe reports the requested computeUnits honestly alongside measured timings.

#import <Foundation/Foundation.h>
#import <CoreML/CoreML.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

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

static int run_model(
    NSString *path,
    MLComputeUnits units,
    const char *units_label,
    NSInteger in_dim,
    NSInteger out_dim,
    const float *x_vals,
    const float *expected,
    int iters,
    double *out_cold_ms,
    double *out_med_ms,
    double *out_max_abs,
    float *out_first,
    NSInteger out_cap
) {
    NSError *err = nil;
    NSURL *url = [NSURL fileURLWithPath:path];
    MLModelConfiguration *cfg = [[MLModelConfiguration alloc] init];
    cfg.computeUnits = units;

    double t0 = now_ms();
    MLModel *model = [MLModel modelWithContentsOfURL:url configuration:cfg error:&err];
    double t1 = now_ms();
    if (!model || err) {
        fprintf(stderr, "CoreML load failed (%s): %s\n",
                units_label, err ? [[err localizedDescription] UTF8String] : "nil model");
        return 1;
    }
    *out_cold_ms = t1 - t0;

    MLMultiArray *xArr = [[MLMultiArray alloc] initWithShape:@[@(in_dim)]
                                                    dataType:MLMultiArrayDataTypeFloat32
                                                       error:&err];
    if (!xArr || err) {
        fprintf(stderr, "MLMultiArray alloc failed: %s\n",
                err ? [[err localizedDescription] UTF8String] : "nil");
        return 2;
    }
    for (NSInteger i = 0; i < in_dim; i++) {
        xArr[i] = @(x_vals[i]);
    }
    MLDictionaryFeatureProvider *input =
        [[MLDictionaryFeatureProvider alloc] initWithDictionary:@{@"x": xArr} error:&err];
    if (!input || err) {
        fprintf(stderr, "FeatureProvider failed: %s\n",
                err ? [[err localizedDescription] UTF8String] : "nil");
        return 3;
    }

    // Warmup
    id<MLFeatureProvider> pred = nil;
    for (int w = 0; w < 20; w++) {
        pred = [model predictionFromFeatures:input error:&err];
        if (!pred || err) {
            fprintf(stderr, "prediction warmup failed (%s): %s\n",
                    units_label, err ? [[err localizedDescription] UTF8String] : "nil");
            return 4;
        }
    }

    double *samples = (double *)calloc((size_t)iters, sizeof(double));
    if (!samples) return 5;
    for (int it = 0; it < iters; it++) {
        double a = now_ms();
        pred = [model predictionFromFeatures:input error:&err];
        double b = now_ms();
        if (!pred || err) {
            free(samples);
            fprintf(stderr, "prediction failed (%s): %s\n",
                    units_label, err ? [[err localizedDescription] UTF8String] : "nil");
            return 6;
        }
        samples[it] = b - a;
    }
    qsort(samples, (size_t)iters, sizeof(double), cmp_double);
    *out_med_ms = samples[iters / 2];
    free(samples);

    MLMultiArray *yArr = [pred featureValueForName:@"y"].multiArrayValue;
    if (!yArr || yArr.count < out_dim) {
        fprintf(stderr, "output multiArray missing or short (%ld < %ld)\n",
                yArr ? (long)yArr.count : -1L, (long)out_dim);
        return 7;
    }

    double max_abs = 0.0;
    for (NSInteger o = 0; o < out_dim; o++) {
        float got = [yArr[o] floatValue];
        if (o < out_cap) out_first[o] = got;
        double d = fabs((double)got - (double)expected[o]);
        if (d > max_abs) max_abs = d;
    }
    *out_max_abs = max_abs;
    return 0;
}

static void fill_large_model(NSInteger dim, float *w, float *b, float *x, float *expected) {
    for (NSInteger k = 0; k < dim; k++) {
        x[k] = (float)((int)((k * 13 + 7) % 29) - 14) * 0.0625f;
    }
    for (NSInteger o = 0; o < dim; o++) {
        b[o] = (float)((int)((o * 5 + 3) % 17) - 8) * 0.125f;
        double acc = (double)b[o];
        for (NSInteger k = 0; k < dim; k++) {
            float wv = (float)((int)(((o * dim + k) * 17 + 1) % 31) - 15) * 0.03125f;
            w[o * dim + k] = wv;
            acc += (double)wv * (double)x[k];
        }
        float v = (float)acc;
        expected[o] = v > 0.0f ? v : 0.0f;
    }
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc < 2 || argc > 3) {
            fprintf(stderr, "usage: %s <linear_relu_2x2.mlmodelc> [linear_relu_256x256.mlmodelc]\n", argv[0]);
            return 2;
        }
        NSString *path2 = [NSString stringWithUTF8String:argv[1]];
        const float x2[2] = {2.0f, 1.0f};
        const float exp2[2] = {4.5f, 0.0f};
        float got2_all[2] = {0.0f, 0.0f};
        float got2_cpu[2] = {0.0f, 0.0f};
        double cold_all = 0, med_all = 0, err_all = 0;
        double cold_cpu = 0, med_cpu = 0, err_cpu = 0;

        int rc = run_model(path2, MLComputeUnitsAll, "MLComputeUnitsAll", 2, 2, x2, exp2, 200,
                           &cold_all, &med_all, &err_all, got2_all, 2);
        if (rc != 0) return rc;
        rc = run_model(path2, MLComputeUnitsCPUOnly, "MLComputeUnitsCPUOnly", 2, 2, x2, exp2, 200,
                       &cold_cpu, &med_cpu, &err_cpu, got2_cpu, 2);
        if (rc != 0) return rc;

        printf("{\"parity_2x2\":{\"expected\":[4.5,0.0],\"all_units\":{\"outputs\":[%.6g,%.6g],"
               "\"max_abs_err_vs_slime\":%.9g,\"cold_load_ms\":%.4f,\"median_ms\":%.5f},"
               "\"cpu_only\":{\"outputs\":[%.6g,%.6g],\"max_abs_err_vs_slime\":%.9g,"
               "\"cold_load_ms\":%.4f,\"median_ms\":%.5f}}",
               got2_all[0], got2_all[1], err_all, cold_all, med_all,
               got2_cpu[0], got2_cpu[1], err_cpu, cold_cpu, med_cpu);

        if (argc == 3) {
            const NSInteger dim = 256;
            float *w = (float *)calloc((size_t)(dim * dim), sizeof(float));
            float *b = (float *)calloc((size_t)dim, sizeof(float));
            float *x = (float *)calloc((size_t)dim, sizeof(float));
            float *exp256 = (float *)calloc((size_t)dim, sizeof(float));
            float *got_all = (float *)calloc((size_t)dim, sizeof(float));
            float *got_cpu = (float *)calloc((size_t)dim, sizeof(float));
            if (!w || !b || !x || !exp256 || !got_all || !got_cpu) return 8;
            fill_large_model(dim, w, b, x, exp256);

            NSString *path256 = [NSString stringWithUTF8String:argv[2]];
            double c256_all = 0, m256_all = 0, e256_all = 0;
            double c256_cpu = 0, m256_cpu = 0, e256_cpu = 0;
            rc = run_model(path256, MLComputeUnitsAll, "MLComputeUnitsAll", dim, dim, x, exp256, 200,
                           &c256_all, &m256_all, &e256_all, got_all, dim);
            if (rc != 0) return rc;
            rc = run_model(path256, MLComputeUnitsCPUOnly, "MLComputeUnitsCPUOnly", dim, dim, x, exp256, 200,
                           &c256_cpu, &m256_cpu, &e256_cpu, got_cpu, dim);
            if (rc != 0) return rc;
            printf(",\"bench_256x256\":{\"all_units\":{\"max_abs_err_vs_fp64\":%.9g,"
                   "\"cold_load_ms\":%.4f,\"median_ms\":%.5f},"
                   "\"cpu_only\":{\"max_abs_err_vs_fp64\":%.9g,"
                   "\"cold_load_ms\":%.4f,\"median_ms\":%.5f}}",
                   e256_all, c256_all, m256_all, e256_cpu, c256_cpu, m256_cpu);
            free(w); free(b); free(x); free(exp256); free(got_all); free(got_cpu);
        }

        printf(",\"compute_units_requested\":\"MLComputeUnitsAll\","
               "\"physical_unit_telemetry\":\"not_exposed_by_public_coreml_api\"}\n");
        if (err_all > 1.0e-5 || err_cpu > 1.0e-5) {
            fprintf(stderr, "FAIL: 2x2 parity error exceeded 1e-5 (all=%g cpu=%g)\n", err_all, err_cpu);
            return 9;
        }
    }
    return 0;
}
