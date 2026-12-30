// E08 benchmark harness: scalar, SIMD, all-core and Metal GPU paths for the
// generated 30-kernel suite. macOS ARM64 only (Metal). Build with build.sh.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include "kernels.h"

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC_RAW, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}

enum { B_SCALAR = 0, B_SIMD = 1, B_CORES = 2, B_GPU = 3, B_COUNT = 4 };
static const char *backend_names[B_COUNT] = {"scalar", "simd", "cores", "gpu"};

// --- all-core worker pool ---------------------------------------------------
#define MAX_THREADS 128
typedef struct {
    pthread_mutex_t mu;
    pthread_cond_t cv_work;
    pthread_cond_t cv_done;
    int nthreads;
    int gen;
    int shutdown;
    int done;
    const float *a;
    const float *b;
    float *out;
    int kid;
    int n;
    int chunks[MAX_THREADS][2];
    pthread_t tids[MAX_THREADS];
} ThreadPool;

static ThreadPool g_pool;
static uint64_t g_pool_spawn_ns = 0;
static int g_pool_ready = 0;

static void *pool_worker(void *arg) {
    int idx = (int)(intptr_t)arg;
    int last = 0;
    for (;;) {
        pthread_mutex_lock(&g_pool.mu);
        while (!g_pool.shutdown && g_pool.gen == last) {
            pthread_cond_wait(&g_pool.cv_work, &g_pool.mu);
        }
        if (g_pool.shutdown) {
            pthread_mutex_unlock(&g_pool.mu);
            break;
        }
        last = g_pool.gen;
        const float *a = g_pool.a;
        const float *b = g_pool.b;
        float *out = g_pool.out;
        int kid = g_pool.kid;
        int n = g_pool.n;
        int s = g_pool.chunks[idx][0];
        int e = g_pool.chunks[idx][1];
        pthread_mutex_unlock(&g_pool.mu);
        if (s < e) {
            simd_kernel_table[kid](a, b, out, s, e, n);
        }
        pthread_mutex_lock(&g_pool.mu);
        g_pool.done++;
        if (g_pool.done == g_pool.nthreads - 1) {
            pthread_cond_signal(&g_pool.cv_done);
        }
        pthread_mutex_unlock(&g_pool.mu);
    }
    return NULL;
}

static void pool_init(void) {
    if (g_pool_ready) return;
    long ncpu = sysconf(_SC_NPROCESSORS_ONLN);
    if (ncpu < 1) ncpu = 1;
    if (ncpu > MAX_THREADS) ncpu = MAX_THREADS;
    memset(&g_pool, 0, sizeof(g_pool));
    pthread_mutex_init(&g_pool.mu, NULL);
    pthread_cond_init(&g_pool.cv_work, NULL);
    pthread_cond_init(&g_pool.cv_done, NULL);
    g_pool.nthreads = (int)ncpu;
    uint64_t t0 = now_ns();
    for (int i = 1; i < g_pool.nthreads; i++) {
        if (pthread_create(&g_pool.tids[i], NULL, pool_worker, (void *)(intptr_t)i) != 0) {
            fprintf(stderr, "pthread_create failed for worker %d\n", i);
            exit(2);
        }
    }
    g_pool_spawn_ns = now_ns() - t0;
    g_pool_ready = 1;
}

static void pool_shutdown(void) {
    if (!g_pool_ready) return;
    pthread_mutex_lock(&g_pool.mu);
    g_pool.shutdown = 1;
    pthread_cond_broadcast(&g_pool.cv_work);
    pthread_mutex_unlock(&g_pool.mu);
    for (int i = 1; i < g_pool.nthreads; i++) {
        pthread_join(g_pool.tids[i], NULL);
    }
    pthread_mutex_destroy(&g_pool.mu);
    pthread_cond_destroy(&g_pool.cv_work);
    pthread_cond_destroy(&g_pool.cv_done);
    g_pool_ready = 0;
}

static void pool_run(int kid, const float *a, const float *b, float *out, int n) {
    int nt = g_pool.nthreads;
    int chunk = (((n + nt - 1) / nt) + 3) & ~3;
    if (chunk < 4) chunk = 4;
    for (int i = 0; i < nt; i++) {
        int s = i * chunk;
        int e = s + chunk;
        if (s > n) s = n;
        if (e > n) e = n;
        g_pool.chunks[i][0] = s;
        g_pool.chunks[i][1] = e;
    }
    pthread_mutex_lock(&g_pool.mu);
    g_pool.a = a;
    g_pool.b = b;
    g_pool.out = out;
    g_pool.kid = kid;
    g_pool.n = n;
    g_pool.done = 0;
    g_pool.gen++;
    pthread_cond_broadcast(&g_pool.cv_work);
    pthread_mutex_unlock(&g_pool.mu);

    int ms = g_pool.chunks[0][0], me = g_pool.chunks[0][1];
    if (ms < me) {
        simd_kernel_table[kid](a, b, out, ms, me, n);
    }
    pthread_mutex_lock(&g_pool.mu);
    while (g_pool.done < nt - 1) {
        pthread_cond_wait(&g_pool.cv_done, &g_pool.mu);
    }
    pthread_mutex_unlock(&g_pool.mu);
}

// --- Metal GPU context ------------------------------------------------------
@interface E08Gpu : NSObject
@property(nonatomic, strong) id<MTLDevice> device;
@property(nonatomic, strong) id<MTLCommandQueue> queue;
@property(nonatomic, strong) NSArray *pipelines;
@property(nonatomic, strong) id<MTLBuffer> ba;
@property(nonatomic, strong) id<MTLBuffer> bb;
@property(nonatomic, strong) id<MTLBuffer> bo;
@property(nonatomic, strong) NSString *deviceName;
@property(nonatomic, strong) NSDictionary *setupTimes;
@end

@implementation E08Gpu
- (instancetype)initWithMetalPath:(NSString *)path maxN:(int)maxN {
    self = [super init];
    if (!self) return nil;
    uint64_t t0 = now_ns();
    id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
    uint64_t dev_ns = now_ns() - t0;
    if (!dev) {
        fprintf(stderr, "no Metal device available\n");
        return nil;
    }
    NSError *err = nil;
    NSString *src = [NSString stringWithContentsOfFile:path encoding:NSUTF8StringEncoding error:&err];
    if (!src) {
        fprintf(stderr, "cannot read Metal source %s: %s\n", [path UTF8String], [[err description] UTF8String]);
        return nil;
    }
    MTLCompileOptions *opts = [[MTLCompileOptions alloc] init];
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    opts.fastMathEnabled = NO;
#pragma clang diagnostic pop
    if (@available(macOS 15.0, *)) {
        opts.mathMode = MTLMathModeSafe;
        opts.mathFloatingPointFunctions = MTLMathFloatingPointFunctionsPrecise;
    }
    t0 = now_ns();
    id<MTLLibrary> lib = [dev newLibraryWithSource:src options:opts error:&err];
    uint64_t lib_ns = now_ns() - t0;
    if (!lib) {
        fprintf(stderr, "Metal compile failed: %s\n", [[err description] UTF8String]);
        return nil;
    }
    t0 = now_ns();
    id<MTLCommandQueue> q = [dev newCommandQueue];
    uint64_t queue_ns = now_ns() - t0;
    if (!q) {
        fprintf(stderr, "Metal queue creation failed\n");
        return nil;
    }
    NSMutableArray *pipes = [NSMutableArray arrayWithCapacity:E08_NUM_KERNELS];
    NSMutableArray *pipe_ns = [NSMutableArray arrayWithCapacity:E08_NUM_KERNELS];
    for (int k = 0; k < E08_NUM_KERNELS; k++) {
        NSString *fnname = [NSString stringWithFormat:@"gpu_k%d", k];
        id<MTLFunction> fn = [lib newFunctionWithName:fnname];
        if (!fn) {
            fprintf(stderr, "missing Metal function %s\n", [fnname UTF8String]);
            return nil;
        }
        t0 = now_ns();
        id<MTLComputePipelineState> p = [dev newComputePipelineStateWithFunction:fn error:&err];
        uint64_t pns = now_ns() - t0;
        if (!p) {
            fprintf(stderr, "pipeline %s failed: %s\n", [fnname UTF8String], [[err description] UTF8String]);
            return nil;
        }
        [pipes addObject:p];
        [pipe_ns addObject:@(pns)];
    }
    t0 = now_ns();
    size_t bytes = (size_t)maxN * sizeof(float);
    id<MTLBuffer> ba = [dev newBufferWithLength:bytes options:MTLResourceStorageModeShared];
    id<MTLBuffer> bb = [dev newBufferWithLength:bytes options:MTLResourceStorageModeShared];
    id<MTLBuffer> bo = [dev newBufferWithLength:bytes options:MTLResourceStorageModeShared];
    uint64_t bufs_ns = now_ns() - t0;
    if (!ba || !bb || !bo) {
        fprintf(stderr, "Metal buffer allocation failed (%zu bytes)\n", bytes);
        return nil;
    }
    NSMutableArray *alloc_ns = [NSMutableArray array];
    for (int i = 0; i < E08_NUM_SIZES; i++) {
        size_t b = (size_t)e08_default_sizes[i] * sizeof(float);
        t0 = now_ns();
        id<MTLBuffer> x = [dev newBufferWithLength:b options:MTLResourceStorageModeShared];
        id<MTLBuffer> y = [dev newBufferWithLength:b options:MTLResourceStorageModeShared];
        id<MTLBuffer> z = [dev newBufferWithLength:b options:MTLResourceStorageModeShared];
        uint64_t ans = now_ns() - t0;
        (void)x;
        (void)y;
        (void)z;
        [alloc_ns addObject:@(ans)];
    }
    self.device = dev;
    self.queue = q;
    self.pipelines = pipes;
    self.ba = ba;
    self.bb = bb;
    self.bo = bo;
    self.deviceName = [dev name];
    self.setupTimes = @{
        @"metal_device_ns": @(dev_ns),
        @"metal_library_ns": @(lib_ns),
        @"metal_queue_ns": @(queue_ns),
        @"metal_pipelines_ns": pipe_ns,
        @"metal_buffers_ns": @(bufs_ns),
        @"metal_buffer_alloc_by_size_ns": alloc_ns,
        @"pool_spawn_ns": @(g_pool_spawn_ns),
        @"pool_threads": @(g_pool.nthreads),
    };
    return self;
}

- (uint64_t)runKernel:(int)kid a:(const float *)a b:(const float *)b out:(float *)out n:(int)n {
    uint64_t t0 = now_ns();
    @autoreleasepool {
        memcpy(self.ba.contents, a, (size_t)n * sizeof(float));
        memcpy(self.bb.contents, b, (size_t)n * sizeof(float));
        id<MTLCommandBuffer> cb = [self.queue commandBuffer];
        id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
        [enc setComputePipelineState:[self.pipelines objectAtIndex:(NSUInteger)kid]];
        [enc setBuffer:self.ba offset:0 atIndex:0];
        [enc setBuffer:self.bb offset:0 atIndex:1];
        [enc setBuffer:self.bo offset:0 atIndex:2];
        int nn = n;
        [enc setBytes:&nn length:sizeof(int) atIndex:3];
        NSUInteger groups = (NSUInteger)((n + 255) / 256);
        [enc dispatchThreadgroups:MTLSizeMake(groups, 1, 1) threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
        [enc endEncoding];
        [cb commit];
        [cb waitUntilCompleted];
        if (cb.status != MTLCommandBufferStatusCompleted) {
            fprintf(stderr, "GPU command failed for kernel %d n=%d status=%ld err=%s\n", kid, n,
                    (long)cb.status, cb.error ? [[cb.error description] UTF8String] : "none");
            exit(3);
        }
        memcpy(out, self.bo.contents, (size_t)n * sizeof(float));
    }
    return now_ns() - t0;
}
@end

static E08Gpu *__strong g_gpu = nil;

// --- inputs, outputs, verification ------------------------------------------
static void fill_inputs(int kid, int n, float *a, float *b) {
    uint64_t state = 0x9E3779B97F4A7C15ull ^ ((uint64_t)(kid + 1) * 0xD1B54A32D192ED03ull) ^ (uint64_t)n;
    for (int i = 0; i < n; i++) {
        state = state * 6364136223846793005ull + 1442695040888963407ull;
        a[i] = (float)((int)((state >> 33) % 17) - 8);
        state = state * 6364136223846793005ull + 1442695040888963407ull;
        b[i] = (float)((int)((state >> 33) % 17) - 8);
    }
}

static int compare_bits(const float *ref, const float *got, int n, int *first_idx) {
    if (memcmp(ref, got, (size_t)n * sizeof(float)) == 0) return 0;
    for (int i = 0; i < n; i++) {
        uint32_t rb, gb;
        memcpy(&rb, &ref[i], 4);
        memcpy(&gb, &got[i], 4);
        if (rb != gb) {
            if (first_idx) *first_idx = i;
            return 1;
        }
    }
    return 1;
}

static uint64_t run_backend_once(int backend, int kid, const float *a, const float *b, float *out, int n) {
    if (backend == B_GPU) {
        return [g_gpu runKernel:kid a:a b:b out:out n:n];
    }
    uint64_t t0 = now_ns();
    if (backend == B_SCALAR) {
        scalar_kernel_table[kid](a, b, out, 0, n, n);
    } else if (backend == B_SIMD) {
        simd_kernel_table[kid](a, b, out, 0, n, n);
    } else {
        pool_run(kid, a, b, out, n);
    }
    return now_ns() - t0;
}

static uint64_t run_backend_batch(int backend, int kid, const float *a, const float *b, float *out, int n, int reps) {
    if (backend == B_GPU) {
        uint64_t total = 0;
        for (int r = 0; r < reps; r++) {
            total += [g_gpu runKernel:kid a:a b:b out:out n:n];
        }
        return total;
    }
    uint64_t t0 = now_ns();
    for (int r = 0; r < reps; r++) {
        if (backend == B_SCALAR) {
            scalar_kernel_table[kid](a, b, out, 0, n, n);
        } else if (backend == B_SIMD) {
            simd_kernel_table[kid](a, b, out, 0, n, n);
        } else {
            pool_run(kid, a, b, out, n);
        }
    }
    return now_ns() - t0;
}

static uint64_t rng_next(uint64_t *s) {
    uint64_t x = *s;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *s = x;
    return x;
}

typedef struct {
    int kernels[E08_NUM_KERNELS];
    int nkernels;
    int sizes[E08_NUM_SIZES];
    int nsizes;
    int backends[B_COUNT];
    int nbackends;
    int trials;
    int warmup;
    uint64_t seed;
    int verify;
    int dump;
    int dump_size;
    const char *dump_path;
    const char *csv_path;
    const char *setup_path;
    const char *build_id;
    const char *host;
    const char *metal_path;
    int max_n;
} Options;

static void int_list(const char *text, int *out, int *count, int max_count) {
    int n = 0;
    const char *p = text;
    while (*p && n < max_count) {
        char *end = NULL;
        long v = strtol(p, &end, 10);
        if (end == p) break;
        out[n++] = (int)v;
        p = end;
        if (*p == ',') p++;
    }
    *count = n;
}

static void parse_backends(const char *text, int *out, int *count) {
    int n = 0;
    const char *p = text;
    while (*p && n < B_COUNT) {
        const char *comma = strchr(p, ',');
        size_t len = comma ? (size_t)(comma - p) : strlen(p);
        int found = 0;
        for (int b = 0; b < B_COUNT; b++) {
            if (strlen(backend_names[b]) == len && strncmp(p, backend_names[b], len) == 0) {
                out[n++] = b;
                found = 1;
                break;
            }
        }
        if (!found) {
            fprintf(stderr, "unknown backend in '%.*s'\n", (int)len, p);
            exit(2);
        }
        if (!comma) break;
        p = comma + 1;
    }
    *count = n;
}

static int backend_enabled(const Options *o, int b) {
    for (int i = 0; i < o->nbackends; i++) if (o->backends[i] == b) return 1;
    return 0;
}

static void setup_defaults(Options *o) {
    memset(o, 0, sizeof(*o));
    o->nkernels = E08_NUM_KERNELS;
    for (int i = 0; i < E08_NUM_KERNELS; i++) o->kernels[i] = i;
    o->nsizes = E08_NUM_SIZES;
    for (int i = 0; i < E08_NUM_SIZES; i++) o->sizes[i] = e08_default_sizes[i];
    o->nbackends = B_COUNT;
    for (int i = 0; i < B_COUNT; i++) o->backends[i] = i;
    o->trials = 15;
    o->warmup = 2;
    o->seed = 1;
    o->build_id = "unknown";
    o->host = "unknown";
    o->dump_size = 64;
}

static void options_max(Options *o) {
    int m = 0;
    for (int i = 0; i < o->nsizes; i++) if (o->sizes[i] > m) m = o->sizes[i];
    o->max_n = m;
}

static void write_setup_json(const Options *o, const char *path) {
    NSDictionary *st = g_gpu ? g_gpu.setupTimes : @{};
    NSMutableDictionary *d = [NSMutableDictionary dictionary];
    d[@"pool_spawn_ns"] = @(g_pool_spawn_ns);
    d[@"pool_threads"] = @(g_pool.nthreads);
    if (g_gpu) {
        d[@"metal_device_ns"] = st[@"metal_device_ns"];
        d[@"metal_library_ns"] = st[@"metal_library_ns"];
        d[@"metal_queue_ns"] = st[@"metal_queue_ns"];
        d[@"metal_pipelines_ns"] = st[@"metal_pipelines_ns"];
        d[@"metal_buffers_ns"] = st[@"metal_buffers_ns"];
        d[@"metal_buffer_alloc_by_size_ns"] = st[@"metal_buffer_alloc_by_size_ns"];
    }
    d[@"sizes"] = @"see kernels.h";
    NSError *err = nil;
    NSData *data = [NSJSONSerialization dataWithJSONObject:d options:NSJSONWritingPrettyPrinted error:&err];
    if (!data || ![data writeToFile:[NSString stringWithUTF8String:path] atomically:YES]) {
        fprintf(stderr, "failed to write setup metadata: %s\n", [[err description] UTF8String]);
        exit(2);
    }
    (void)o;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        Options o;
        setup_defaults(&o);
        for (int i = 1; i < argc; i++) {
            const char *a = argv[i];
            if (strcmp(a, "--verify") == 0) {
                o.verify = 1;
            } else if (strcmp(a, "--dump") == 0 && i + 2 < argc) {
                o.dump = 1;
                o.dump_size = atoi(argv[++i]);
                o.dump_path = argv[++i];
            } else if (strcmp(a, "--bench") == 0 && i + 1 < argc) {
                o.csv_path = argv[++i];
            } else if (strcmp(a, "--setup-json") == 0 && i + 1 < argc) {
                o.setup_path = argv[++i];
            } else if (strcmp(a, "--kernels") == 0 && i + 1 < argc) {
                int_list(argv[++i], o.kernels, &o.nkernels, E08_NUM_KERNELS);
            } else if (strcmp(a, "--sizes") == 0 && i + 1 < argc) {
                int_list(argv[++i], o.sizes, &o.nsizes, E08_NUM_SIZES);
            } else if (strcmp(a, "--backends") == 0 && i + 1 < argc) {
                parse_backends(argv[++i], o.backends, &o.nbackends);
            } else if (strcmp(a, "--trials") == 0 && i + 1 < argc) {
                o.trials = atoi(argv[++i]);
            } else if (strcmp(a, "--warmup") == 0 && i + 1 < argc) {
                o.warmup = atoi(argv[++i]);
            } else if (strcmp(a, "--seed") == 0 && i + 1 < argc) {
                o.seed = strtoull(argv[++i], NULL, 0);
            } else if (strcmp(a, "--build-id") == 0 && i + 1 < argc) {
                o.build_id = argv[++i];
            } else if (strcmp(a, "--host") == 0 && i + 1 < argc) {
                o.host = argv[++i];
            } else if (strcmp(a, "--metal") == 0 && i + 1 < argc) {
                o.metal_path = argv[++i];
            } else {
                fprintf(stderr, "unknown or incomplete argument: %s\n", a);
                return 2;
            }
        }
        options_max(&o);
        int need_gpu = o.dump ? 0 : backend_enabled(&o, B_GPU);
        if (o.dump) need_gpu = 0;
        pool_init();
        if (need_gpu) {
            if (!o.metal_path) {
                fprintf(stderr, "--metal PATH is required for the gpu backend\n");
                return 2;
            }
            g_gpu = [[E08Gpu alloc] initWithMetalPath:[NSString stringWithUTF8String:o.metal_path] maxN:o.max_n];
            if (!g_gpu) return 2;
        }
        if (o.setup_path) {
            if (!g_gpu) {
                fprintf(stderr, "--setup-json needs the gpu backend\n");
                return 2;
            }
            write_setup_json(&o, o.setup_path);
            pool_shutdown();
            return 0;
        }

        size_t max_n = (size_t)o.max_n;
        float *a = NULL, *b = NULL, *out = NULL, *ref = NULL;
        if (o.dump) {
            int n = o.dump_size;
            a = malloc((size_t)n * sizeof(float));
            b = malloc((size_t)n * sizeof(float));
            out = malloc((size_t)n * sizeof(float));
            ref = malloc((size_t)n * sizeof(float));
            if (!a || !b || !out || !ref) return 2;
            FILE *f = fopen(o.dump_path, "w");
            if (!f) return 2;
            for (int ki = 0; ki < o.nkernels; ki++) {
                int kid = o.kernels[ki];
                fill_inputs(kid, n, a, b);
                scalar_kernel_table[kid](a, b, ref, 0, n, n);
                fprintf(f, "%d", kid);
                for (int i = 0; i < n; i++) {
                    uint32_t bits;
                    memcpy(&bits, &ref[i], 4);
                    fprintf(f, " %08x", bits);
                }
                fprintf(f, "\n");
            }
            fclose(f);
            free(a); free(b); free(out); free(ref);
            pool_shutdown();
            return 0;
        }

        a = malloc(max_n * sizeof(float));
        b = malloc(max_n * sizeof(float));
        out = malloc(max_n * sizeof(float));
        ref = malloc(max_n * sizeof(float));
        if (!a || !b || !out || !ref) {
            fprintf(stderr, "host allocation failed\n");
            return 2;
        }

        if (o.verify) {
            long checked = 0, bad = 0;
            for (int si = 0; si < o.nsizes; si++) {
                int n = o.sizes[si];
                for (int ki = 0; ki < o.nkernels; ki++) {
                    int kid = o.kernels[ki];
                    fill_inputs(kid, n, a, b);
                    scalar_kernel_table[kid](a, b, ref, 0, n, n);
                    // Determinism pass: scalar recomputed into out must match ref.
                    scalar_kernel_table[kid](a, b, out, 0, n, n);
                    int idx = -1;
                    if (compare_bits(ref, out, n, &idx)) {
                        printf("MISMATCH backend=scalar-rerun kernel=%d(%s) size=%d index=%d\n",
                               kid, e08_kernel_names[kid], n, idx);
                        bad++;
                    }
                    checked++;
                    for (int bi = 0; bi < o.nbackends; bi++) {
                        int backend = o.backends[bi];
                        if (backend == B_SCALAR) continue;
                        memset(out, 0, (size_t)n * sizeof(float));
                        run_backend_once(backend, kid, a, b, out, n);
                        idx = -1;
                        if (compare_bits(ref, out, n, &idx)) {
                            printf("MISMATCH backend=%s kernel=%d(%s) size=%d index=%d\n",
                                   backend_names[backend], kid, e08_kernel_names[kid], n, idx);
                            bad++;
                        }
                        checked++;
                    }
                }
            }
            printf("verify cells_checked=%ld mismatches=%ld kernels=%d sizes=%d\n", checked, bad, o.nkernels, o.nsizes);
            free(a); free(b); free(out); free(ref);
            pool_shutdown();
            return bad == 0 ? 0 : 1;
        }

        if (o.csv_path) {
            FILE *csv = fopen(o.csv_path, "w");
            if (!csv) {
                fprintf(stderr, "cannot open %s\n", o.csv_path);
                return 2;
            }
            fprintf(csv, "build_id,host,backend,kernel_id,kernel_name,category,size,trial,reps,total_ns,ns_per_call,verified\n");
            int total_cells = o.nsizes * o.nkernels;
            int done_cells = 0;
            for (int si = 0; si < o.nsizes; si++) {
                int n = o.sizes[si];
                int reps = 1024 / n;
                if (reps < 1) reps = 1;
                if (reps > 64) reps = 64;
                for (int ki = 0; ki < o.nkernels; ki++) {
                    int kid = o.kernels[ki];
                    fill_inputs(kid, n, a, b);
                    scalar_kernel_table[kid](a, b, ref, 0, n, n);
                    // Validate every selected backend once before timing.
                    for (int bi = 0; bi < o.nbackends; bi++) {
                        int backend = o.backends[bi];
                        memset(out, 0, (size_t)n * sizeof(float));
                        run_backend_once(backend, kid, a, b, out, n);
                        int idx = -1;
                        if (compare_bits(ref, out, n, &idx)) {
                            fprintf(stderr, "bench validation failed backend=%s kernel=%d size=%d index=%d\n",
                                    backend_names[backend], kid, n, idx);
                            fclose(csv);
                            return 1;
                        }
                    }
                    // Warmups.
                    for (int w = 0; w < o.warmup; w++) {
                        for (int bi = 0; bi < o.nbackends; bi++) {
                            run_backend_batch(o.backends[bi], kid, a, b, out, n, 1);
                        }
                    }
                    // Paired randomized-order trials.
                    for (int t = 0; t < o.trials; t++) {
                        int order[B_COUNT];
                        for (int i = 0; i < o.nbackends; i++) order[i] = o.backends[i];
                        uint64_t rs = o.seed ^ ((uint64_t)(kid + 1) * 0x9E3779B97F4A7C15ull) ^
                                      ((uint64_t)(n + 1) * 0xBF58476D1CE4E5B9ull) ^ (uint64_t)(t + 1);
                        if (rs == 0) rs = 0x123456789abcdefull;
                        for (int i = o.nbackends - 1; i > 0; i--) {
                            int j = (int)(rng_next(&rs) % (uint64_t)(i + 1));
                            int tmp = order[i]; order[i] = order[j]; order[j] = tmp;
                        }
                        for (int oi = 0; oi < o.nbackends; oi++) {
                            int backend = order[oi];
                            uint64_t total = run_backend_batch(backend, kid, a, b, out, n, reps);
                            double per_call = (double)total / (double)reps;
                            fprintf(csv, "%s,%s,%s,%d,%s,%s,%d,%d,%d,%llu,%.3f,1\n",
                                    o.build_id, o.host, backend_names[backend], kid,
                                    e08_kernel_names[kid], e08_kernel_categories[kid], n, t, reps,
                                    (unsigned long long)total, per_call);
                        }
                    }
                    done_cells++;
                    if ((done_cells % 30) == 0) {
                        fprintf(stderr, "cell %d/%d\n", done_cells, total_cells);
                    }
                }
            }
            fclose(csv);
        } else if (!o.verify) {
            fprintf(stderr, "nothing to do; pass --verify, --bench CSV, --dump N PATH or --setup-json PATH\n");
            free(a); free(b); free(out); free(ref);
            pool_shutdown();
            return 2;
        }
        free(a); free(b); free(out); free(ref);
        pool_shutdown();
        return 0;
    }
}
