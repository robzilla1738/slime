// E01 Metal runner: verifies raw/exact kernels against the independent oracle
// and records paired GPU timing. Usage: runner <data-dir> <kernels.metal>
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { N = 1000000, OPS = 6, WORKGROUP = 64, WARMUPS = 5, TRIALS = 31 };

typedef enum BindKind { BIND_AB, BIND_A, BIND_ABC, BIND_AB_REPS, BIND_A_REPS, BIND_ABC_REPS } BindKind;
enum Op { OP_ADD = 0, OP_MUL, OP_DIV, OP_SQRT, OP_FMA, OP_LT, OP_COUNT };

typedef struct {
    const char *name;
    const char *raw;
    const char *exact;
    BindKind single_bind;
    BindKind loop_bind;
    const char *loop_raw;
    const char *loop_exact;
    int has_loop;
    uint loop_reps;
} OpInfo;

static const OpInfo kOps[OPS] = {
    {"add", "raw_add", "exact_add", BIND_AB, BIND_AB_REPS, "loop_raw_add", "loop_exact_add", 1, 256},
    {"mul", "raw_mul", "exact_mul", BIND_AB, BIND_AB_REPS, "loop_raw_mul", "loop_exact_mul", 1, 256},
    {"div", "raw_div", "exact_div", BIND_AB, BIND_AB_REPS, "loop_raw_div", "loop_exact_div", 1, 256},
    {"sqrt", "raw_sqrt", "exact_sqrt", BIND_A, BIND_A_REPS, "loop_raw_sqrt", "loop_exact_sqrt", 1, 64},
    {"fma", "raw_fma", "exact_fma", BIND_ABC, BIND_ABC_REPS, "loop_raw_fma", "loop_exact_fma", 1, 256},
    {"lt", "raw_lt", "exact_lt", BIND_AB, BIND_AB, NULL, NULL, 0, 0},
};

static int is_nan(uint32_t b) {
    return (b & 0x7f800000u) == 0x7f800000u && (b & 0x7fffffu) != 0;
}
static int same(uint32_t a, uint32_t b) {
    if (is_nan(a) && is_nan(b)) return 1;
    return a == b;
}
static int is_normal_bits(uint32_t b) {
    uint32_t e = b & 0x7f800000u;
    return e != 0u && e != 0x7f800000u;
}
static int in_normal_scope(int opi, uint32_t a, uint32_t b, uint32_t c, uint32_t w) {
    if (!is_normal_bits(a)) return 0;
    if (opi == OP_SQRT) return is_normal_bits(w);
    if (opi == OP_LT) return is_normal_bits(b);
    if (!is_normal_bits(b)) return 0;
    if (opi == OP_FMA) return is_normal_bits(c) && is_normal_bits(w);
    return is_normal_bits(w);
}
static uint32_t ordered(uint32_t b) {
    return (b & 0x80000000u) ? ~b : (b | 0x80000000u);
}

static void die(const char *msg) {
    fprintf(stderr, "runner: %s\n", msg);
    exit(1);
}

static id<MTLLibrary> compile_lib(id<MTLDevice> dev, NSString *base, int safe) {
    NSString *src = safe ? [@"#pragma METAL fp math_mode(safe)\n" stringByAppendingString:base] : base;
    NSError *err = nil;
    id<MTLLibrary> lib = [dev newLibraryWithSource:src options:nil error:&err];
    if (!lib) {
        fprintf(stderr, "Metal compile error: %s\n", err.localizedDescription.UTF8String);
        exit(2);
    }
    return lib;
}

static id<MTLComputePipelineState> get_pipe(id<MTLDevice> dev, id<MTLLibrary> lib,
                                            NSString *name, NSMutableDictionary *cache) {
    id<MTLComputePipelineState> ps = cache[name];
    if (ps) return ps;
    id<MTLFunction> fn = [lib newFunctionWithName:name];
    if (!fn) {
        fprintf(stderr, "missing kernel %s\n", name.UTF8String);
        exit(3);
    }
    NSError *err = nil;
    ps = [dev newComputePipelineStateWithFunction:fn error:&err];
    if (!ps) {
        fprintf(stderr, "pipeline error %s: %s\n", name.UTF8String, err.localizedDescription.UTF8String);
        exit(4);
    }
    cache[name] = ps;
    return ps;
}

static double run_kernel(id<MTLCommandQueue> queue, id<MTLComputePipelineState> ps,
                       BindKind kind, id<MTLBuffer> A, id<MTLBuffer> B, id<MTLBuffer> C,
                       id<MTLBuffer> O, uint32_t count, uint32_t reps) {
    @autoreleasepool {
        id<MTLCommandBuffer> cmd = [queue commandBuffer];
        id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
        [enc setComputePipelineState:ps];
        switch (kind) {
            case BIND_AB:
                [enc setBuffer:A offset:0 atIndex:0];
                [enc setBuffer:B offset:0 atIndex:1];
                [enc setBuffer:O offset:0 atIndex:2];
                break;
            case BIND_A:
                [enc setBuffer:A offset:0 atIndex:0];
                [enc setBuffer:O offset:0 atIndex:2];
                break;
            case BIND_ABC:
                [enc setBuffer:A offset:0 atIndex:0];
                [enc setBuffer:B offset:0 atIndex:1];
                [enc setBuffer:C offset:0 atIndex:2];
                [enc setBuffer:O offset:0 atIndex:3];
                break;
            case BIND_AB_REPS:
                [enc setBuffer:A offset:0 atIndex:0];
                [enc setBuffer:B offset:0 atIndex:1];
                [enc setBuffer:O offset:0 atIndex:2];
                [enc setBytes:&reps length:sizeof(reps) atIndex:3];
                break;
            case BIND_A_REPS:
                [enc setBuffer:A offset:0 atIndex:0];
                [enc setBuffer:O offset:0 atIndex:2];
                [enc setBytes:&reps length:sizeof(reps) atIndex:3];
                break;
            case BIND_ABC_REPS:
                [enc setBuffer:A offset:0 atIndex:0];
                [enc setBuffer:B offset:0 atIndex:1];
                [enc setBuffer:C offset:0 atIndex:2];
                [enc setBuffer:O offset:0 atIndex:3];
                [enc setBytes:&reps length:sizeof(reps) atIndex:4];
                break;
        }
        uint32_t groups = (count + WORKGROUP - 1) / WORKGROUP;
        [enc dispatchThreadgroups:MTLSizeMake(groups, 1, 1)
            threadsPerThreadgroup:MTLSizeMake(WORKGROUP, 1, 1)];
        [enc endEncoding];
        [cmd commit];
        [cmd waitUntilCompleted];
        if (cmd.status != MTLCommandBufferStatusCompleted) {
            fprintf(stderr, "command buffer failed: %s\n", cmd.error.localizedDescription.UTF8String);
            exit(5);
        }
        double us = (cmd.GPUEndTime - cmd.GPUStartTime) * 1e6;
        if (!(us > 0)) die("nonpositive GPU timestamp");
        return us;
    }
}

typedef struct {
    uint32_t differences;
    uint32_t nan_mismatch;
    uint32_t signed_zero;
    uint32_t max_ulp;
    uint32_t beyond_one;
} DiffStats;

static DiffStats compare(const uint32_t *got, const uint32_t *want, uint32_t count) {
    DiffStats d = {0, 0, 0, 0, 0};
    for (uint32_t i = 0; i < count; i++) {
        uint32_t g = got[i], w = want[i];
        if (same(g, w)) continue;
        d.differences++;
        int gn = is_nan(g), wn = is_nan(w);
        if (gn != wn) d.nan_mismatch++;
        if ((g & 0x7fffffffu) == 0 && (w & 0x7fffffffu) == 0) d.signed_zero++;
        if (!gn && !wn) {
            uint32_t og = ordered(g), ow = ordered(w);
            uint32_t dist = og > ow ? og - ow : ow - og;
            if (dist > d.max_ulp) d.max_ulp = dist;
            if (dist > 1) d.beyond_one++;
        }
    }
    return d;
}

static int cmp_double(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

static double median(double *v, int n) {
    double tmp[TRIALS];
    memcpy(tmp, v, sizeof(double) * (size_t)n);
    qsort(tmp, (size_t)n, sizeof(double), cmp_double);
    return tmp[n / 2];
}
static double percentile(double *v, int n, int p) {
    double tmp[TRIALS];
    memcpy(tmp, v, sizeof(double) * (size_t)n);
    qsort(tmp, (size_t)n, sizeof(double), cmp_double);
    int idx = (p * n - 1) / 100;
    if (idx < 0) idx = 0;
    if (idx >= n) idx = n - 1;
    return tmp[idx];
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc != 3) {
            fprintf(stderr, "usage: %s <data-dir> <kernels.metal>\n", argv[0]);
            return 2;
        }
        NSString *dir = @(argv[1]);
        NSData *cd = [NSData dataWithContentsOfFile:[dir stringByAppendingPathComponent:@"corpus.bin"]];
        NSData *ed = [NSData dataWithContentsOfFile:[dir stringByAppendingPathComponent:@"expected.bin"]];
        if (cd.length != (NSUInteger)3 * N * 4 || ed.length != (NSUInteger)OPS * N * 4)
            die("bad corpus or expected size");
        const uint32_t *in = cd.bytes;
        const uint32_t *exp = ed.bytes;
        NSError *err = nil;
        NSString *src = [NSString stringWithContentsOfFile:@(argv[2]) encoding:NSUTF8StringEncoding error:&err];
        if (!src) die("cannot read kernels.metal");

        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) die("no Metal device");
        id<MTLCommandQueue> queue = [dev newCommandQueue];
        if (!queue) die("no Metal command queue");
        NSOperatingSystemVersion osv = [[NSProcessInfo processInfo] operatingSystemVersion];
        printf("environment,device=%s,os=%ld.%ld.%ld,metal=true\n", dev.name.UTF8String,
               (long)osv.majorVersion, (long)osv.minorVersion, (long)osv.patchVersion);

        id<MTLLibrary> lib_fast = compile_lib(dev, src, 0);
        id<MTLLibrary> lib_safe = compile_lib(dev, src, 1);
        NSMutableDictionary *cache_fast = [NSMutableDictionary dictionary];
        NSMutableDictionary *cache_safe = [NSMutableDictionary dictionary];

        id<MTLBuffer> A = [dev newBufferWithBytes:in length:(NSUInteger)N * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> B = [dev newBufferWithBytes:in + N length:(NSUInteger)N * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> C = [dev newBufferWithBytes:in + 2 * N length:(NSUInteger)N * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> O = [dev newBufferWithLength:(NSUInteger)N * 4 options:MTLResourceStorageModeShared];
        if (!A || !B || !C || !O) die("buffer allocation failed");

        // ---- verification ----
        struct { const char *mode; int safe; const char *name; int op_index; } verify[] = {
            {"fast", 0, "raw_add", 0}, {"fast", 0, "raw_mul", 1}, {"fast", 0, "raw_div", 2},
            {"fast", 0, "raw_sqrt", 3}, {"fast", 0, "raw_fma", 4}, {"fast", 0, "raw_lt", 5},
            {"fast", 0, "raw_sqrt_precise", 3},
            {"fast", 0, "exact_add", 0}, {"fast", 0, "exact_mul", 1}, {"fast", 0, "exact_div", 2},
            {"fast", 0, "exact_sqrt", 3}, {"fast", 0, "exact_fma", 4}, {"fast", 0, "exact_lt", 5},
            {"fast", 0, "native_div", 2}, {"fast", 0, "native_sqrt", 3},
            {"safe", 1, "raw_add", 0}, {"safe", 1, "raw_mul", 1}, {"safe", 1, "raw_div", 2},
            {"safe", 1, "raw_sqrt", 3}, {"safe", 1, "raw_fma", 4}, {"safe", 1, "raw_lt", 5},
            {"safe", 1, "raw_sqrt_precise", 3},
            {"safe", 1, "exact_add", 0}, {"safe", 1, "exact_mul", 1}, {"safe", 1, "exact_div", 2},
            {"safe", 1, "exact_sqrt", 3}, {"safe", 1, "exact_fma", 4}, {"safe", 1, "exact_lt", 5},
            {"safe", 1, "native_div", 2}, {"safe", 1, "native_sqrt", 3},
        };
        for (size_t k = 0; k < sizeof(verify) / sizeof(verify[0]); k++) {
            int safe = verify[k].safe;
            id<MTLLibrary> lib = safe ? lib_safe : lib_fast;
            NSMutableDictionary *cache = safe ? cache_safe : cache_fast;
            int opi = verify[k].op_index;
            const OpInfo *oi = &kOps[opi];
            id<MTLComputePipelineState> ps = get_pipe(dev, lib, @(verify[k].name), cache);
            run_kernel(queue, ps, oi->single_bind, A, B, C, O, N, 0);
            const uint32_t *want = exp + (size_t)opi * N;
            const uint32_t *got = O.contents;
            DiffStats d = compare(got, want, N);
            uint32_t normal_diff = 0;
            for (uint32_t i = 0; i < N; i++) {
                if (same(got[i], want[i])) continue;
                if (in_normal_scope(opi, in[i], in[N + i], in[2 * N + i], want[i])) normal_diff++;
            }
            printf("verification,mode=%s,kernel=%s,op=%s,differences=%u,normal_scope_differences=%u,"
                   "nan_mismatch=%u,signed_zero=%u,beyond_one_ulp=%u,max_ulp=%u\n",
                   verify[k].mode, verify[k].name, oi->name, d.differences, normal_diff, d.nan_mismatch,
                   d.signed_zero, d.beyond_one, d.max_ulp);
            fflush(stdout);
        }

        // Reassociation control: compare left and right GPU sums and left to host.
        {
            id<MTLComputePipelineState> pl = get_pipe(dev, lib_fast, @"raw_sum_left", cache_fast);
            id<MTLComputePipelineState> pr = get_pipe(dev, lib_fast, @"raw_sum_right", cache_fast);
            id<MTLBuffer> OL = [dev newBufferWithLength:(NSUInteger)N * 4 options:MTLResourceStorageModeShared];
            id<MTLBuffer> ORt = [dev newBufferWithLength:(NSUInteger)N * 4 options:MTLResourceStorageModeShared];
            run_kernel(queue, pl, BIND_ABC, A, B, C, OL, N, 0);
            run_kernel(queue, pr, BIND_ABC, A, B, C, ORt, N, 0);
            const uint32_t *ol = OL.contents, *orr = ORt.contents;
            const uint32_t *a = in, *b = in + N, *c = in + 2 * N;
            uint32_t left_right_diff = 0, host_left_diff = 0;
            for (uint32_t i = 0; i < N; i++) {
                if (!same(ol[i], orr[i])) left_right_diff++;
                float x, y, z;
                uint32_t bx = a[i], by = b[i], bz = c[i];
                memcpy(&x, &bx, 4); memcpy(&y, &by, 4); memcpy(&z, &bz, 4);
                float left = (x + y) + z;
                uint32_t bl; memcpy(&bl, &left, 4);
                if (!same(ol[i], bl)) host_left_diff++;
            }
            printf("reassociation,default_fast,left_vs_right=%u,gpu_left_vs_host_left=%u\n",
                   left_right_diff, host_left_diff);
        }

        // ---- timing helpers ----
        id<MTLBuffer> AN = [dev newBufferWithLength:(NSUInteger)N * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> BN = [dev newBufferWithLength:(NSUInteger)N * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> CN = [dev newBufferWithLength:(NSUInteger)N * 4 options:MTLResourceStorageModeShared];
        if (!AN || !BN || !CN) die("normal timing buffer allocation failed");
        uint32_t *an = AN.contents, *bn = BN.contents, *cn = CN.contents;
        for (uint32_t i = 0; i < N; i++) {
            uint32_t j = i % 200000u;
            an[i] = in[j];
            bn[i] = in[N + j];
            cn[i] = in[2 * N + j];
        }

        typedef struct { const char *name; id<MTLBuffer> A, B, C, O; } WorkSet;
        WorkSet wmixed = {"mixed", A, B, C, O};
        WorkSet wnormal = {"normal", AN, BN, CN, O};

        // ---- single-pass timing: paired raw vs candidate ----
        for (int li = 0; li < 2; li++) {
            int safe = li;
            id<MTLLibrary> lib = safe ? lib_safe : lib_fast;
            NSMutableDictionary *cache = safe ? cache_safe : cache_fast;
            for (int di = 0; di < 2; di++) {
                WorkSet *w = di == 0 ? &wmixed : &wnormal;
                for (int oi = 0; oi < OPS; oi++) {
                    const OpInfo *op = &kOps[oi];
                    id<MTLComputePipelineState> ps_raw = get_pipe(dev, lib, @(op->raw), cache);
                    id<MTLComputePipelineState> ps_cand = get_pipe(dev, lib, @(op->exact), cache);
                    double tr[TRIALS], tc[TRIALS];
                    for (int k = 0; k < WARMUPS; k++) {
                        run_kernel(queue, ps_raw, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                        run_kernel(queue, ps_cand, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                    }
                    for (int t = 0; t < TRIALS; t++) {
                        if ((t & 1) == 0) {
                            tr[t] = run_kernel(queue, ps_raw, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                            tc[t] = run_kernel(queue, ps_cand, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                        } else {
                            tc[t] = run_kernel(queue, ps_cand, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                            tr[t] = run_kernel(queue, ps_raw, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                        }
                    }
                    double mr = median(tr, TRIALS), mc = median(tc, TRIALS);
                    printf("timing,kind=single,dataset=%s,mode=%s,op=%s,pair=portable_vs_raw,reps=1,"
                           "trials=%d,raw_median_us=%.3f,cand_median_us=%.3f,ratio=%.4f,"
                           "raw_p95_us=%.3f,cand_p95_us=%.3f,raw_min_us=%.3f,cand_min_us=%.3f,"
                           "raw_ns_per_op=%.4f,cand_ns_per_op=%.4f\n",
                           w->name, safe ? "safe" : "fast", op->name, TRIALS, mr, mc, mc / mr,
                           percentile(tr, TRIALS, 95), percentile(tc, TRIALS, 95),
                           percentile(tr, TRIALS, 1), percentile(tc, TRIALS, 1),
                           mr * 1000.0 / N, mc * 1000.0 / N);
                    printf("samples,kind=single,dataset=%s,mode=%s,op=%s,pair=portable_vs_raw,raw_us=",
                           w->name, safe ? "safe" : "fast", op->name);
                    for (int t = 0; t < TRIALS; t++) printf("%s%.3f", t ? ";" : "", tr[t]);
                    printf(",cand_us=");
                    for (int t = 0; t < TRIALS; t++) printf("%s%.3f", t ? ";" : "", tc[t]);
                    printf("\n");
                    fflush(stdout);
                }
            }
        }

        // Native/portable chip-specific variants on both datasets.
        for (int di = 0; di < 2; di++) {
            WorkSet *w = di == 0 ? &wmixed : &wnormal;
            struct { int raw_safe; int cand_safe; const char *op; const char *raw; const char *cand; const char *pair; int bind_idx; } variants[] = {
                {1, 1, "div", "raw_div", "native_div", "native_vs_raw_safe", OP_DIV},
                {1, 1, "div", "raw_div", "exact_div", "portable_vs_raw_safe", OP_DIV},
                {0, 1, "div", "raw_div", "native_div", "native_vs_raw_fast", OP_DIV},
                {0, 0, "sqrt", "raw_sqrt", "native_sqrt", "native_vs_raw_fast", OP_SQRT},
                {0, 0, "sqrt", "raw_sqrt", "exact_sqrt", "portable_vs_raw_fast", OP_SQRT},
            };
            for (size_t vi = 0; vi < sizeof(variants) / sizeof(variants[0]); vi++) {
                int raw_safe = variants[vi].raw_safe;
                int cand_safe = variants[vi].cand_safe;
                id<MTLLibrary> raw_lib = raw_safe ? lib_safe : lib_fast;
                id<MTLLibrary> cand_lib = cand_safe ? lib_safe : lib_fast;
                NSMutableDictionary *raw_cache = raw_safe ? cache_safe : cache_fast;
                NSMutableDictionary *cand_cache = cand_safe ? cache_safe : cache_fast;
                const OpInfo *op = &kOps[variants[vi].bind_idx];
                id<MTLComputePipelineState> ps_raw = get_pipe(dev, raw_lib, @(variants[vi].raw), raw_cache);
                id<MTLComputePipelineState> ps_cand = get_pipe(dev, cand_lib, @(variants[vi].cand), cand_cache);
                double tr[TRIALS], tc[TRIALS];
                for (int k = 0; k < WARMUPS; k++) {
                    run_kernel(queue, ps_raw, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                    run_kernel(queue, ps_cand, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                }
                for (int t = 0; t < TRIALS; t++) {
                    if ((t & 1) == 0) {
                        tr[t] = run_kernel(queue, ps_raw, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                        tc[t] = run_kernel(queue, ps_cand, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                    } else {
                        tc[t] = run_kernel(queue, ps_cand, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                        tr[t] = run_kernel(queue, ps_raw, op->single_bind, w->A, w->B, w->C, w->O, N, 0);
                    }
                }
                double mr = median(tr, TRIALS), mc = median(tc, TRIALS);
                printf("timing,kind=single,dataset=%s,mode=%s/%s,op=%s,pair=%s,reps=1,"
                       "trials=%d,raw_median_us=%.3f,cand_median_us=%.3f,ratio=%.4f,"
                       "raw_p95_us=%.3f,cand_p95_us=%.3f,raw_min_us=%.3f,cand_min_us=%.3f,"
                       "raw_ns_per_op=%.4f,cand_ns_per_op=%.4f\n",
                       w->name, raw_safe ? "safe" : "fast", cand_safe ? "safe" : "fast",
                       variants[vi].op, variants[vi].pair,
                       TRIALS, mr, mc, mc / mr,
                       percentile(tr, TRIALS, 95), percentile(tc, TRIALS, 95),
                       percentile(tr, TRIALS, 1), percentile(tc, TRIALS, 1),
                       mr * 1000.0 / N, mc * 1000.0 / N);
                printf("samples,kind=single,dataset=%s,mode=%s/%s,op=%s,pair=%s,raw_us=",
                       w->name, raw_safe ? "safe" : "fast", cand_safe ? "safe" : "fast",
                       variants[vi].op, variants[vi].pair);
                for (int t = 0; t < TRIALS; t++) printf("%s%.3f", t ? ";" : "", tr[t]);
                printf(",cand_us=");
                for (int t = 0; t < TRIALS; t++) printf("%s%.3f", t ? ";" : "", tc[t]);
                printf("\n");
                fflush(stdout);
            }
        }

        // ---- loop timing: isolates arithmetic price on normal values ----
        for (int oi = 0; oi < OPS; oi++) {
            const OpInfo *op = &kOps[oi];
            if (!op->has_loop) continue;
            id<MTLComputePipelineState> ps_raw = get_pipe(dev, lib_fast, @(op->loop_raw), cache_fast);
            id<MTLComputePipelineState> ps_exact = get_pipe(dev, lib_fast, @(op->loop_exact), cache_fast);
            uint32_t reps = op->loop_reps;
            double tr[TRIALS], tc[TRIALS];
            for (int k = 0; k < WARMUPS; k++) {
                run_kernel(queue, ps_raw, op->loop_bind, A, B, C, O, N, reps);
                run_kernel(queue, ps_exact, op->loop_bind, A, B, C, O, N, reps);
            }
            for (int t = 0; t < TRIALS; t++) {
                if ((t & 1) == 0) {
                    tr[t] = run_kernel(queue, ps_raw, op->loop_bind, A, B, C, O, N, reps);
                    tc[t] = run_kernel(queue, ps_exact, op->loop_bind, A, B, C, O, N, reps);
                } else {
                    tc[t] = run_kernel(queue, ps_exact, op->loop_bind, A, B, C, O, N, reps);
                    tr[t] = run_kernel(queue, ps_raw, op->loop_bind, A, B, C, O, N, reps);
                }
            }
            double mr = median(tr, TRIALS), mc = median(tc, TRIALS);
            double ops = (double)N * (double)reps;
            printf("timing,kind=loop,dataset=normal_loop,mode=fast,op=%s,pair=portable_vs_raw,reps=%u,"
                   "trials=%d,raw_median_us=%.3f,cand_median_us=%.3f,ratio=%.4f,"
                   "raw_p95_us=%.3f,cand_p95_us=%.3f,raw_min_us=%.3f,cand_min_us=%.3f,"
                   "raw_ns_per_op=%.5f,cand_ns_per_op=%.5f\n",
                   op->name, reps, TRIALS, mr, mc, mc / mr,
                   percentile(tr, TRIALS, 95), percentile(tc, TRIALS, 95),
                   percentile(tr, TRIALS, 1), percentile(tc, TRIALS, 1),
                   mr * 1000.0 / ops, mc * 1000.0 / ops);
            printf("samples,kind=loop,dataset=normal_loop,mode=fast,op=%s,pair=portable_vs_raw,raw_us=",
                   op->name);
            for (int t = 0; t < TRIALS; t++) printf("%s%.3f", t ? ";" : "", tr[t]);
            printf(",cand_us=");
            for (int t = 0; t < TRIALS; t++) printf("%s%.3f", t ? ";" : "", tc[t]);
            printf("\n");
            fflush(stdout);
        }
        struct { int raw_safe; int cand_safe; const char *op; const char *raw; const char *cand; const char *pair; const char *mode; int opi; uint32_t reps; } loop_variants[] = {
            {1, 1, "div", "loop_raw_div", "loop_native_div", "native_vs_raw_safe", "safe/safe", OP_DIV, 256},
            {0, 1, "div", "loop_raw_div", "loop_native_div", "native_vs_raw_fast", "fast/safe", OP_DIV, 256},
            {0, 0, "sqrt", "loop_raw_sqrt", "loop_native_sqrt", "native_vs_raw_fast", "fast/fast", OP_SQRT, 64},
        };
        for (size_t vi = 0; vi < sizeof(loop_variants) / sizeof(loop_variants[0]); vi++) {
            int raw_safe = loop_variants[vi].raw_safe;
            int cand_safe = loop_variants[vi].cand_safe;
            id<MTLLibrary> raw_lib = raw_safe ? lib_safe : lib_fast;
            id<MTLLibrary> cand_lib = cand_safe ? lib_safe : lib_fast;
            NSMutableDictionary *raw_cache = raw_safe ? cache_safe : cache_fast;
            NSMutableDictionary *cand_cache = cand_safe ? cache_safe : cache_fast;
            const OpInfo *op = &kOps[loop_variants[vi].opi];
            id<MTLComputePipelineState> ps_raw = get_pipe(dev, raw_lib, @(loop_variants[vi].raw), raw_cache);
            id<MTLComputePipelineState> ps_cand = get_pipe(dev, cand_lib, @(loop_variants[vi].cand), cand_cache);
            uint32_t reps = loop_variants[vi].reps;
            double tr[TRIALS], tc[TRIALS];
            for (int k = 0; k < WARMUPS; k++) {
                run_kernel(queue, ps_raw, op->loop_bind, A, B, C, O, N, reps);
                run_kernel(queue, ps_cand, op->loop_bind, A, B, C, O, N, reps);
            }
            for (int t = 0; t < TRIALS; t++) {
                if ((t & 1) == 0) {
                    tr[t] = run_kernel(queue, ps_raw, op->loop_bind, A, B, C, O, N, reps);
                    tc[t] = run_kernel(queue, ps_cand, op->loop_bind, A, B, C, O, N, reps);
                } else {
                    tc[t] = run_kernel(queue, ps_cand, op->loop_bind, A, B, C, O, N, reps);
                    tr[t] = run_kernel(queue, ps_raw, op->loop_bind, A, B, C, O, N, reps);
                }
            }
            double mr = median(tr, TRIALS), mc = median(tc, TRIALS);
            double ops = (double)N * (double)reps;
            printf("timing,kind=loop,dataset=normal_loop,mode=%s,op=%s,pair=%s,reps=%u,"
                   "trials=%d,raw_median_us=%.3f,cand_median_us=%.3f,ratio=%.4f,"
                   "raw_p95_us=%.3f,cand_p95_us=%.3f,raw_min_us=%.3f,cand_min_us=%.3f,"
                   "raw_ns_per_op=%.5f,cand_ns_per_op=%.5f\n",
                   loop_variants[vi].mode, loop_variants[vi].op, loop_variants[vi].pair,
                   reps, TRIALS, mr, mc, mc / mr,
                   percentile(tr, TRIALS, 95), percentile(tc, TRIALS, 95),
                   percentile(tr, TRIALS, 1), percentile(tc, TRIALS, 1),
                   mr * 1000.0 / ops, mc * 1000.0 / ops);
            printf("samples,kind=loop,dataset=normal_loop,mode=%s,op=%s,pair=%s,raw_us=",
                   loop_variants[vi].mode, loop_variants[vi].op, loop_variants[vi].pair);
            for (int t = 0; t < TRIALS; t++) printf("%s%.3f", t ? ";" : "", tr[t]);
            printf(",cand_us=");
            for (int t = 0; t < TRIALS; t++) printf("%s%.3f", t ? ";" : "", tc[t]);
            printf("\n");
            fflush(stdout);
        }
    }
    return 0;
}
