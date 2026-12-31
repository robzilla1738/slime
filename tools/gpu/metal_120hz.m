// Physical Metal 3 / Apple Silicon 120 Hz pacing & readback harness for Slime-emitted MSL 2.1.
// Build:
//   clang -fobjc-arc -O2 -Wall -Wextra -Werror tools/gpu/metal_120hz.m \
//     -framework Foundation -framework Metal -framework QuartzCore -framework AppKit \
//     -o target/gpu-fixtures/metal_120hz
// Run:
//   target/gpu-fixtures/metal_120hz --fixtures target/gpu-fixtures --duration 60 --mode display

#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#import <mach/mach.h>
#import <mach/mach_time.h>
#import <malloc/malloc.h>
#import <math.h>
#import <pthread.h>
#import <stdatomic.h>
#import <stdint.h>
#import <stdio.h>
#import <stdlib.h>
#import <string.h>
#include "../../runtime/slime-rt-gpu/slime_metal_readback.h"

// Libsystem malloc hook used to measure host-thread allocations inside the frame loop.
typedef void (*MallocLoggerFn)(uint32_t type, uintptr_t arg1, uintptr_t arg2,
                               uintptr_t arg3, uintptr_t result, uint32_t num_hot_frames);
extern MallocLoggerFn malloc_logger;

#define MALLOC_LOG_ALLOC 2
#define MALLOC_LOG_FREE 4
#define MALLOC_LOG_HAS_SZ 1

static _Atomic uint64_t g_alloc_calls = 0;
static _Atomic uint64_t g_alloc_bytes = 0;
static _Atomic int g_track_allocs = 0;
static pthread_t g_tracked_thread;

static void HostMallocLogger(uint32_t type, uintptr_t arg1, uintptr_t arg2,
                             uintptr_t arg3, uintptr_t result, uint32_t num_hot_frames) {
    (void)arg1;
    (void)result;
    (void)num_hot_frames;
    if (!atomic_load_explicit(&g_track_allocs, memory_order_relaxed)) {
        return;
    }
    if (!pthread_equal(pthread_self(), g_tracked_thread)) {
        return;
    }
    uint32_t op = type & (MALLOC_LOG_ALLOC | MALLOC_LOG_FREE);
    if (op == MALLOC_LOG_ALLOC) {
        atomic_fetch_add_explicit(&g_alloc_calls, 1, memory_order_relaxed);
        if (type & MALLOC_LOG_HAS_SZ) {
            atomic_fetch_add_explicit(&g_alloc_bytes, (uint64_t)arg3, memory_order_relaxed);
        } else {
            atomic_fetch_add_explicit(&g_alloc_bytes, (uint64_t)arg2, memory_order_relaxed);
        }
    }
}

typedef struct {
    uint32_t n;
    uint32_t pad0;
    uint32_t pad1;
    uint32_t pad2;
} MatDims;

typedef struct {
    float phase;
    float scale;
    float aspect;
    float pad;
} FrameUniform;

typedef struct {
    uint32_t sizes[4];
} BufferSizes;

static uint64_t current_rss_bytes(void) {
    struct mach_task_basic_info info;
    mach_msg_type_number_t count = MACH_TASK_BASIC_INFO_COUNT;
    if (task_info(mach_task_self(), MACH_TASK_BASIC_INFO, (task_info_t)&info, &count) != KERN_SUCCESS) {
        return 0;
    }
    return (uint64_t)info.resident_size;
}

static mach_timebase_info_data_t g_tb;
static double ticks_to_ms(uint64_t ticks) {
    return (double)ticks * (double)g_tb.numer / (double)g_tb.denom / 1e6;
}
static uint64_t ns_to_ticks(uint64_t ns) {
    return (uint64_t)((__uint128_t)ns * g_tb.denom / g_tb.numer);
}

static int cmp_double(const void *a, const void *b) {
    double da = *(const double *)a;
    double db = *(const double *)b;
    return (da > db) - (da < db);
}

typedef struct {
    double p50;
    double p95;
    double p99;
    double max;
} Stats;

static Stats compute_stats(double *samples, size_t count) {
    Stats s = {0, 0, 0, 0};
    if (count == 0) {
        return s;
    }
    double *copy = malloc(count * sizeof(double));
    if (!copy) {
        return s;
    }
    memcpy(copy, samples, count * sizeof(double));
    qsort(copy, count, sizeof(double), cmp_double);
    s.p50 = copy[(size_t)ceil(0.50 * (double)count) - 1];
    s.p95 = copy[(size_t)ceil(0.95 * (double)count) - 1];
    s.p99 = copy[(size_t)ceil(0.99 * (double)count) - 1];
    s.max = copy[count - 1];
    free(copy);
    return s;
}

static uint32_t f32_ulp_diff(float a, float b) {
    int32_t ia = 0, ib = 0;
    memcpy(&ia, &a, sizeof(ia));
    memcpy(&ib, &b, sizeof(ib));
    if (ia < 0) ia = (int32_t)0x80000000 - ia;
    if (ib < 0) ib = (int32_t)0x80000000 - ib;
    int64_t d = (int64_t)ia - (int64_t)ib;
    return (uint32_t)(d < 0 ? -d : d);
}

static id<MTLLibrary> load_msl(id<MTLDevice> dev, NSString *dir, NSString *name, NSError **err) {
    NSString *path = [dir stringByAppendingPathComponent:[NSString stringWithFormat:@"%@.msl", name]];
    NSString *src = [NSString stringWithContentsOfFile:path encoding:NSUTF8StringEncoding error:err];
    if (!src) {
        return nil;
    }
    MTLCompileOptions *opts = [[MTLCompileOptions alloc] init];
    opts.languageVersion = MTLLanguageVersion2_1;
    return [dev newLibraryWithSource:src options:opts error:err];
}

typedef struct {
    id<MTLDevice> device;
    id<MTLCommandQueue> queue;
    id<MTLComputePipelineState> reduce_pso;
    id<MTLComputePipelineState> prefix_pso;
    id<MTLComputePipelineState> matmul_pso;
    id<MTLRenderPipelineState> particles_pso;

    id<MTLBuffer> reduce_in;
    id<MTLBuffer> reduce_out;
    id<MTLBuffer> reduce_sizes;

    id<MTLBuffer> prefix_in;
    id<MTLBuffer> prefix_out;
    id<MTLBuffer> prefix_sizes;

    id<MTLBuffer> mat_dims;
    id<MTLBuffer> mat_a;
    id<MTLBuffer> mat_b;
    id<MTLBuffer> mat_c;
    id<MTLBuffer> mat_sizes;

    id<MTLBuffer> particle_uniform;
    id<MTLBuffer> particle_pos;
    id<MTLBuffer> particle_color;
    id<MTLTexture> offscreen_tex;

    id<MTLCounterSampleBuffer> counter_buf;
    NSUInteger counter_slot;
    BOOL use_counter_timestamps;
    uint64_t calib_cpu0;
    uint64_t calib_gpu0;

    uint32_t reduce_count;
    uint32_t reduce_groups;
    uint32_t prefix_count;
    uint32_t prefix_groups;
    uint32_t mat_n;
    uint32_t particle_count;
    MTLPixelFormat render_format;
} Harness;

static void encode_frame_work(Harness *h, id<MTLCommandBuffer> cb, id<MTLTexture> target,
                              float phase, uint32_t sample_pair_idx, BOOL record_timestamps) {
    // Update pre-allocated uniform buffer in place (zero allocation).
    FrameUniform *fu = (FrameUniform *)[h->particle_uniform contents];
    fu->phase = phase;
    fu->scale = 0.012f;
    fu->aspect = (float)target.width / (float)target.height;
    fu->pad = 0.0f;

    MTLComputePassDescriptor *cpd = [MTLComputePassDescriptor computePassDescriptor];
    if (record_timestamps && h->use_counter_timestamps) {
        cpd.sampleBufferAttachments[0].sampleBuffer = h->counter_buf;
        cpd.sampleBufferAttachments[0].startOfEncoderSampleIndex = sample_pair_idx * 4;
        cpd.sampleBufferAttachments[0].endOfEncoderSampleIndex = sample_pair_idx * 4 + 1;
    }
    id<MTLComputeCommandEncoder> ce = [cb computeCommandEncoderWithDescriptor:cpd];
    // 1. Tiled workgroup reduction (64 threads/group).
    [ce setComputePipelineState:h->reduce_pso];
    [ce setBuffer:h->reduce_in offset:0 atIndex:0];
    [ce setBuffer:h->reduce_out offset:0 atIndex:1];
    [ce setBuffer:h->reduce_sizes offset:0 atIndex:30];
    [ce setThreadgroupMemoryLength:256 atIndex:0];
    [ce dispatchThreadgroups:MTLSizeMake(h->reduce_groups, 1, 1)
       threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];

    // 2. Tiled workgroup inclusive prefix sum (Hillis-Steele, 2x 256 B threadgroup tiles).
    [ce memoryBarrierWithScope:MTLBarrierScopeBuffers];
    [ce setComputePipelineState:h->prefix_pso];
    [ce setBuffer:h->prefix_in offset:0 atIndex:0];
    [ce setBuffer:h->prefix_out offset:0 atIndex:1];
    [ce setBuffer:h->prefix_sizes offset:0 atIndex:30];
    [ce setThreadgroupMemoryLength:256 atIndex:0];
    [ce setThreadgroupMemoryLength:256 atIndex:1];
    [ce dispatchThreadgroups:MTLSizeMake(h->prefix_groups, 1, 1)
       threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];

    // 3. Tiled 8x8 matrix multiply (64x64 FP32, 2x 256 B threadgroup tiles).
    [ce setComputePipelineState:h->matmul_pso];
    [ce setBuffer:h->mat_dims offset:0 atIndex:0];
    [ce setBuffer:h->mat_a offset:0 atIndex:1];
    [ce setBuffer:h->mat_b offset:0 atIndex:2];
    [ce setBuffer:h->mat_c offset:0 atIndex:3];
    [ce setBuffer:h->mat_sizes offset:0 atIndex:30];
    [ce setThreadgroupMemoryLength:256 atIndex:0];
    [ce setThreadgroupMemoryLength:256 atIndex:1];
    [ce dispatchThreadgroups:MTLSizeMake(h->mat_n / 8, h->mat_n / 8, 1)
       threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
    [ce endEncoding];

    // 4. Instanced SoA particle render pass.
    MTLRenderPassDescriptor *rpd = [MTLRenderPassDescriptor renderPassDescriptor];
    rpd.colorAttachments[0].texture = target;
    rpd.colorAttachments[0].loadAction = MTLLoadActionClear;
    rpd.colorAttachments[0].clearColor = MTLClearColorMake(0.03, 0.04, 0.06, 1.0);
    rpd.colorAttachments[0].storeAction = MTLStoreActionStore;
    if (record_timestamps && h->use_counter_timestamps) {
        rpd.sampleBufferAttachments[0].sampleBuffer = h->counter_buf;
        rpd.sampleBufferAttachments[0].startOfVertexSampleIndex = sample_pair_idx * 4 + 2;
        rpd.sampleBufferAttachments[0].endOfFragmentSampleIndex = sample_pair_idx * 4 + 3;
    }
    id<MTLRenderCommandEncoder> re = [cb renderCommandEncoderWithDescriptor:rpd];
    [re setRenderPipelineState:h->particles_pso];
    [re setVertexBuffer:h->particle_uniform offset:0 atIndex:0];
    [re setVertexBuffer:h->particle_pos offset:0 atIndex:1];
    [re setVertexBuffer:h->particle_color offset:0 atIndex:2];
    [re drawPrimitives:MTLPrimitiveTypeTriangleStrip
           vertexStart:0
           vertexCount:4
         instanceCount:h->particle_count];
    [re endEncoding];
}

static BOOL verify_readbacks(Harness *h, double *reduce_err_out, uint32_t *matmul_ulp_out,
                             double *matmul_err_out, uint8_t *center_px_out) {
    id<MTLCommandBuffer> cb = [h->queue commandBuffer];
    encode_frame_work(h, cb, h->offscreen_tex, 0.0f, 0, NO);
    __attribute__((objc_precise_lifetime)) id<MTLBuffer> pixels =
        slime_encode_readback(cb, h->offscreen_tex);
    if (!pixels) {
        fprintf(stderr, "Failed to encode particle texture readback on %s\n", h->device.name.UTF8String);
        return NO;
    }
    [cb commit];
    [cb waitUntilCompleted];
    if (cb.error || cb.status != MTLCommandBufferStatusCompleted) {
        fprintf(stderr, "Metal readback command buffer failed: %s\n",
                cb.error ? cb.error.localizedDescription.UTF8String : "incomplete");
        return NO;
    }

    // Check tiled_reduce.
    const float *rin = (const float *)[h->reduce_in contents];
    const float *rout = (const float *)[h->reduce_out contents];
    double max_reduce_err = 0.0;
    for (uint32_t g = 0; g < h->reduce_groups; g++) {
        double ref = 0.0;
        for (uint32_t i = 0; i < 64; i++) {
            ref += (double)rin[g * 64 + i];
        }
        double err = fabs((double)rout[g] - ref);
        if (err > max_reduce_err) max_reduce_err = err;
        if (err > 1e-3) {
            fprintf(stderr, "tiled_reduce mismatch group %u: got %.6f ref %.6f\n", g, rout[g], ref);
            return NO;
        }
    }
    *reduce_err_out = max_reduce_err;

    // Check tiled_prefix_sum (exact u32 equality).
    const uint32_t *pin = (const uint32_t *)[h->prefix_in contents];
    const uint32_t *pout = (const uint32_t *)[h->prefix_out contents];
    for (uint32_t g = 0; g < h->prefix_groups; g++) {
        uint32_t acc = 0;
        for (uint32_t i = 0; i < 64; i++) {
            acc += pin[g * 64 + i];
            uint32_t got = pout[g * 64 + i];
            if (got != acc) {
                fprintf(stderr, "tiled_prefix_sum mismatch group %u idx %u: got %u ref %u\n",
                        g, i, got, acc);
                return NO;
            }
        }
    }

    // Check tiled_matmul.
    const float *ma = (const float *)[h->mat_a contents];
    const float *mb = (const float *)[h->mat_b contents];
    const float *mc = (const float *)[h->mat_c contents];
    double max_mat_err = 0.0;
    uint32_t max_ulp = 0;
    for (uint32_t r = 0; r < h->mat_n; r++) {
        for (uint32_t c = 0; c < h->mat_n; c++) {
            float ref = 0.0f;
            for (uint32_t k = 0; k < h->mat_n; k++) {
                ref += ma[r * h->mat_n + k] * mb[k * h->mat_n + c];
            }
            float got = mc[r * h->mat_n + c];
            double err = fabs((double)got - (double)ref);
            uint32_t ulp = f32_ulp_diff(got, ref);
            if (err > max_mat_err) max_mat_err = err;
            if (ulp > max_ulp) max_ulp = ulp;
            if (err > 1e-3) {
                fprintf(stderr, "tiled_matmul mismatch (%u,%u): got %.6f ref %.6f\n", r, c, got, ref);
                return NO;
            }
        }
    }
    *matmul_err_out = max_mat_err;
    *matmul_ulp_out = max_ulp;

    // Check instanced render produced pixels above clear color.
    uint32_t w = (uint32_t)h->offscreen_tex.width;
    uint32_t ht = (uint32_t)h->offscreen_tex.height;
    const uint8_t *px = pixels.contents;
    uint32_t lit = 0;
    BOOL is_bgra = (h->render_format == MTLPixelFormatBGRA8Unorm);
    size_t r_off = is_bgra ? 2 : 0;
    size_t b_off = is_bgra ? 0 : 2;
    for (size_t i = 0; i < (size_t)w * ht; i++) {
        if (px[i * 4 + r_off] > 20 || px[i * 4 + 1] > 20 || px[i * 4 + b_off] > 25) {
            lit++;
        }
    }
    const uint8_t *center = px + ((ht / 2) * w + (w / 2)) * 4;
    center_px_out[0] = center[r_off];
    center_px_out[1] = center[1];
    center_px_out[2] = center[b_off];
    center_px_out[3] = center[3];
    if (lit < 1000) {
        fprintf(stderr, "particles_draw lit only %u pixels (expected >= 1000)\n", lit);
        return NO;
    }
    return YES;
}

static void write_counter_gpu_ms(Harness *h, NSUInteger sample_frames, double *gpu_ms_out,
                                 double *compute_ms_out, double *render_ms_out, size_t *out_count) {
    *out_count = 0;
    if (!h->use_counter_timestamps || sample_frames == 0) {
        return;
    }
    NSData *data = [h->counter_buf resolveCounterRange:NSMakeRange(0, sample_frames * 4)];
    if (!data || data.length < sample_frames * 4 * sizeof(MTLCounterResultTimestamp)) {
        return;
    }
    const MTLCounterResultTimestamp *ts = (const MTLCounterResultTimestamp *)data.bytes;
    uint64_t cpu_end = 0, gpu_end = 0;
    [h->device sampleTimestamps:&cpu_end gpuTimestamp:&gpu_end];
    // Both sampleTimestamps outputs and MTLCounterResultTimestamp values are in nanoseconds on Metal 3.
    double gpu_to_ms = 1e-6;
    if (cpu_end > h->calib_cpu0 && gpu_end > h->calib_gpu0) {
        gpu_to_ms = ((double)(cpu_end - h->calib_cpu0) * 1e-6) / (double)(gpu_end - h->calib_gpu0);
    }
    size_t valid = 0;
    for (NSUInteger i = 0; i < sample_frames; i++) {
        uint64_t c0 = ts[i * 4 + 0].timestamp;
        uint64_t c1 = ts[i * 4 + 1].timestamp;
        uint64_t r0 = ts[i * 4 + 2].timestamp;
        uint64_t r1 = ts[i * 4 + 3].timestamp;
        if (c0 == MTLCounterErrorValue || c1 == MTLCounterErrorValue ||
            r0 == MTLCounterErrorValue || r1 == MTLCounterErrorValue) {
            continue;
        }
        if (c1 >= c0 && r1 >= r0 && r1 >= c0) {
            double c_ms = (double)(c1 - c0) * gpu_to_ms;
            double r_ms = (double)(r1 - r0) * gpu_to_ms;
            double tot_ms = (double)(r1 - c0) * gpu_to_ms;
            if (compute_ms_out) compute_ms_out[valid] = c_ms;
            if (render_ms_out) render_ms_out[valid] = r_ms;
            gpu_ms_out[valid] = tot_ms;
            valid++;
        }
    }
    *out_count = valid;
}

typedef struct {
    Harness *h;
    CAMetalLayer *layer;
    NSWindow *window;
    double duration_s;
    uint64_t start_ticks;
    uint64_t last_cb_ticks;
    uint64_t frames;
    uint64_t missed_interval;
    size_t cap;
    double *gpu_ms;
    double *cmd_gpu_ms;
    double *cpu_encode_ms;
    double *interval_ms;
    size_t cmd_gpu_count;
    size_t interval_count;
    uint64_t rss_start;
    uint64_t rss_end;
    malloc_statistics_t zone_start;
    malloc_statistics_t zone_end;
    dispatch_semaphore_t inflight;
    BOOL done;
    BOOL failed;
    BOOL tracking_started;
} DisplayRunner;

@interface DisplayDelegate : NSObject
@property (nonatomic, assign) DisplayRunner *runner;
- (void)onTick:(CADisplayLink *)link;
@end

@implementation DisplayDelegate
- (void)onTick:(CADisplayLink *)link {
    (void)link;
    @autoreleasepool {
        DisplayRunner *r = self.runner;
        if (r->done) {
            return;
        }
        uint64_t now = mach_absolute_time();
        if (!r->tracking_started) {
            // Warm up 10 frames before enabling strict allocation & timing capture.
            if (r->frames < 10) {
                id<CAMetalDrawable> drawable = [r->layer nextDrawable];
                if (!drawable) return;
                id<MTLCommandBuffer> cb = [r->h->queue commandBufferWithUnretainedReferences];
                encode_frame_work(r->h, cb, drawable.texture, (float)r->frames * 0.01f, 0, NO);
                [cb presentDrawable:drawable];
                [cb commit];
                r->frames++;
                return;
            }
            r->frames = 0;
            r->start_ticks = now;
            r->last_cb_ticks = now;
            r->rss_start = current_rss_bytes();
            malloc_zone_statistics(malloc_default_zone(), &r->zone_start);
            r->tracking_started = YES;
            g_tracked_thread = pthread_self();
            atomic_store(&g_alloc_calls, 0);
            atomic_store(&g_alloc_bytes, 0);
            atomic_store(&g_track_allocs, 1);
            return;
        }

        double elapsed_s = ticks_to_ms(now - r->start_ticks) / 1000.0;
        if (elapsed_s >= r->duration_s || r->frames >= r->cap) {
            atomic_store(&g_track_allocs, 0);
            malloc_zone_statistics(malloc_default_zone(), &r->zone_end);
            r->rss_end = current_rss_bytes();
            r->done = YES;
            CFRunLoopStop(CFRunLoopGetMain());
            return;
        }

        double dt_ms = ticks_to_ms(now - r->last_cb_ticks);
        r->last_cb_ticks = now;
        if (r->interval_count < r->cap) {
            r->interval_ms[r->interval_count++] = dt_ms;
        }
        if (dt_ms > 8.3333333 + 0.5) {
            r->missed_interval++;
        }

        dispatch_semaphore_wait(r->inflight, DISPATCH_TIME_FOREVER);
        id<CAMetalDrawable> drawable = [r->layer nextDrawable];
        if (!drawable) {
            dispatch_semaphore_signal(r->inflight);
            return;
        }

        uint64_t enc0 = mach_absolute_time();
        id<MTLCommandBuffer> cb = [r->h->queue commandBufferWithUnretainedReferences];
        uint32_t sample_idx = (uint32_t)(r->frames < 1024 ? r->frames : 0);
        BOOL sample = r->h->use_counter_timestamps && (r->frames < 1024);
        encode_frame_work(r->h, cb, drawable.texture, (float)r->frames * 0.015f, sample_idx, sample);
        uint64_t enc1 = mach_absolute_time();
        if (r->frames < r->cap) {
            r->cpu_encode_ms[r->frames] = ticks_to_ms(enc1 - enc0);
        }

        uint64_t slot = r->frames;
        [cb addCompletedHandler:^(id<MTLCommandBuffer> completed) {
            if (completed.error || completed.status != MTLCommandBufferStatusCompleted) {
                r->failed = YES;
            } else if (slot < r->cap && completed.GPUEndTime > completed.GPUStartTime) {
                r->cmd_gpu_ms[slot] = (completed.GPUEndTime - completed.GPUStartTime) * 1000.0;
            }
            dispatch_semaphore_signal(r->inflight);
        }];
        [cb presentDrawable:drawable];
        [cb commit];
        r->frames++;
    }
}
@end

int main(int argc, const char **argv) {
    @autoreleasepool {
        mach_timebase_info(&g_tb);
        NSString *fixtures = @"target/gpu-fixtures";
        double duration_s = 5.0;
        BOOL use_display = YES;
        BOOL verify_only = NO;
        NSString *json_out = nil;

        for (int i = 1; i < argc; i++) {
            if (strcmp(argv[i], "--fixtures") == 0 && i + 1 < argc) {
                fixtures = [NSString stringWithUTF8String:argv[++i]];
            } else if (strcmp(argv[i], "--duration") == 0 && i + 1 < argc) {
                duration_s = atof(argv[++i]);
            } else if (strcmp(argv[i], "--mode") == 0 && i + 1 < argc) {
                const char *m = argv[++i];
                if (strcmp(m, "headless") == 0) {
                    use_display = NO;
                } else if (strcmp(m, "display") == 0) {
                    use_display = YES;
                } else {
                    fprintf(stderr, "Unknown --mode %s (use display or headless)\n", m);
                    return 2;
                }
            } else if (strcmp(argv[i], "--verify-only") == 0) {
                verify_only = YES;
            } else if (strcmp(argv[i], "--json") == 0 && i + 1 < argc) {
                json_out = [NSString stringWithUTF8String:argv[++i]];
            }
        }

        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        id<MTLCommandQueue> queue = [dev newCommandQueue];
        if (!dev || !queue) {
            fprintf(stderr, "No Metal device or queue available\n");
            return 1;
        }

        NSError *err = nil;
        id<MTLLibrary> lib_reduce = load_msl(dev, fixtures, @"tiled_reduce", &err);
        if (!lib_reduce) { fprintf(stderr, "tiled_reduce MSL failed: %s\n", err.localizedDescription.UTF8String); return 1; }
        id<MTLLibrary> lib_prefix = load_msl(dev, fixtures, @"tiled_prefix_sum", &err);
        if (!lib_prefix) { fprintf(stderr, "tiled_prefix_sum MSL failed: %s\n", err.localizedDescription.UTF8String); return 1; }
        id<MTLLibrary> lib_matmul = load_msl(dev, fixtures, @"tiled_matmul", &err);
        if (!lib_matmul) { fprintf(stderr, "tiled_matmul MSL failed: %s\n", err.localizedDescription.UTF8String); return 1; }
        id<MTLLibrary> lib_particles = load_msl(dev, fixtures, @"particles_draw", &err);
        if (!lib_particles) { fprintf(stderr, "particles_draw MSL failed: %s\n", err.localizedDescription.UTF8String); return 1; }

        Harness h = {0};
        h.device = dev;
        h.queue = queue;
        h.reduce_count = 4096;
        h.reduce_groups = h.reduce_count / 64;
        h.prefix_count = 4096;
        h.prefix_groups = h.prefix_count / 64;
        h.mat_n = 64;
        h.particle_count = 16384;
        h.render_format = use_display ? MTLPixelFormatBGRA8Unorm : MTLPixelFormatRGBA8Unorm;

        h.reduce_pso = [dev newComputePipelineStateWithFunction:[lib_reduce newFunctionWithName:@"tiled_reduce"] error:&err];
        if (!h.reduce_pso) { fprintf(stderr, "reduce PSO failed: %s\n", err.localizedDescription.UTF8String); return 1; }
        h.prefix_pso = [dev newComputePipelineStateWithFunction:[lib_prefix newFunctionWithName:@"tiled_prefix_sum"] error:&err];
        if (!h.prefix_pso) { fprintf(stderr, "prefix PSO failed: %s\n", err.localizedDescription.UTF8String); return 1; }
        h.matmul_pso = [dev newComputePipelineStateWithFunction:[lib_matmul newFunctionWithName:@"tiled_matmul"] error:&err];
        if (!h.matmul_pso) { fprintf(stderr, "matmul PSO failed: %s\n", err.localizedDescription.UTF8String); return 1; }

        MTLVertexDescriptor *vd = [[MTLVertexDescriptor alloc] init];
        vd.attributes[0].format = MTLVertexFormatFloat2;
        vd.attributes[0].offset = 0;
        vd.attributes[0].bufferIndex = 1;
        vd.layouts[1].stride = sizeof(float) * 2;
        vd.layouts[1].stepFunction = MTLVertexStepFunctionPerInstance;
        vd.attributes[1].format = MTLVertexFormatFloat4;
        vd.attributes[1].offset = 0;
        vd.attributes[1].bufferIndex = 2;
        vd.layouts[2].stride = sizeof(float) * 4;
        vd.layouts[2].stepFunction = MTLVertexStepFunctionPerInstance;

        MTLRenderPipelineDescriptor *rpd = [[MTLRenderPipelineDescriptor alloc] init];
        rpd.vertexFunction = [lib_particles newFunctionWithName:@"particles_vs"];
        rpd.fragmentFunction = [lib_particles newFunctionWithName:@"particles_fs"];
        rpd.vertexDescriptor = vd;
        rpd.colorAttachments[0].pixelFormat = h.render_format;
        rpd.colorAttachments[0].blendingEnabled = YES;
        rpd.colorAttachments[0].sourceRGBBlendFactor = MTLBlendFactorSourceAlpha;
        rpd.colorAttachments[0].destinationRGBBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
        rpd.colorAttachments[0].sourceAlphaBlendFactor = MTLBlendFactorOne;
        rpd.colorAttachments[0].destinationAlphaBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
        h.particles_pso = [dev newRenderPipelineStateWithDescriptor:rpd error:&err];
        if (!h.particles_pso) { fprintf(stderr, "particles PSO failed: %s\n", err.localizedDescription.UTF8String); return 1; }

        // Pre-allocate ALL buffers and textures once before verification or pacing loop.
        h.reduce_in = [dev newBufferWithLength:h.reduce_count * sizeof(float) options:MTLResourceStorageModeShared];
        h.reduce_out = [dev newBufferWithLength:h.reduce_groups * sizeof(float) options:MTLResourceStorageModeShared];
        h.reduce_sizes = [dev newBufferWithLength:sizeof(BufferSizes) options:MTLResourceStorageModeShared];
        BufferSizes *rs = (BufferSizes *)h.reduce_sizes.contents;
        rs->sizes[0] = h.reduce_count * sizeof(float);
        rs->sizes[1] = h.reduce_groups * sizeof(float);

        float *rin = (float *)h.reduce_in.contents;
        for (uint32_t i = 0; i < h.reduce_count; i++) {
            rin[i] = (float)((int32_t)(i % 17) - 8) * 0.25f;
        }

        h.prefix_in = [dev newBufferWithLength:h.prefix_count * sizeof(uint32_t) options:MTLResourceStorageModeShared];
        h.prefix_out = [dev newBufferWithLength:h.prefix_count * sizeof(uint32_t) options:MTLResourceStorageModeShared];
        h.prefix_sizes = [dev newBufferWithLength:sizeof(BufferSizes) options:MTLResourceStorageModeShared];
        BufferSizes *ps = (BufferSizes *)h.prefix_sizes.contents;
        ps->sizes[0] = h.prefix_count * sizeof(uint32_t);
        ps->sizes[1] = h.prefix_count * sizeof(uint32_t);

        uint32_t *pin = (uint32_t *)h.prefix_in.contents;
        for (uint32_t i = 0; i < h.prefix_count; i++) {
            pin[i] = (i % 13) + 1;
        }

        h.mat_dims = [dev newBufferWithLength:sizeof(MatDims) options:MTLResourceStorageModeShared];
        ((MatDims *)h.mat_dims.contents)->n = h.mat_n;
        h.mat_a = [dev newBufferWithLength:h.mat_n * h.mat_n * sizeof(float) options:MTLResourceStorageModeShared];
        h.mat_b = [dev newBufferWithLength:h.mat_n * h.mat_n * sizeof(float) options:MTLResourceStorageModeShared];
        h.mat_c = [dev newBufferWithLength:h.mat_n * h.mat_n * sizeof(float) options:MTLResourceStorageModeShared];
        h.mat_sizes = [dev newBufferWithLength:sizeof(BufferSizes) options:MTLResourceStorageModeShared];
        BufferSizes *ms = (BufferSizes *)h.mat_sizes.contents;
        ms->sizes[0] = h.mat_n * h.mat_n * sizeof(float);
        ms->sizes[1] = h.mat_n * h.mat_n * sizeof(float);
        ms->sizes[2] = h.mat_n * h.mat_n * sizeof(float);

        float *ma = (float *)h.mat_a.contents;
        float *mb = (float *)h.mat_b.contents;
        for (uint32_t i = 0; i < h.mat_n * h.mat_n; i++) {
            ma[i] = (float)((int32_t)(i % 11) - 5) * 0.125f;
            mb[i] = (float)((int32_t)((i * 7) % 13) - 6) * 0.125f;
        }

        h.particle_uniform = [dev newBufferWithLength:sizeof(FrameUniform) options:MTLResourceStorageModeShared];
        h.particle_pos = [dev newBufferWithLength:h.particle_count * sizeof(float) * 2 options:MTLResourceStorageModeShared];
        h.particle_color = [dev newBufferWithLength:h.particle_count * sizeof(float) * 4 options:MTLResourceStorageModeShared];
        float *ppos = (float *)h.particle_pos.contents;
        float *pcol = (float *)h.particle_color.contents;
        for (uint32_t i = 0; i < h.particle_count; i++) {
            float t = (float)i / (float)h.particle_count;
            float a = t * 6.2831853f * 19.0f;
            float rad = 0.05f + 0.80f * sqrtf(t);
            ppos[i * 2 + 0] = cosf(a) * rad;
            ppos[i * 2 + 1] = sinf(a) * rad;
            pcol[i * 4 + 0] = 0.1f + 0.8f * t;
            pcol[i * 4 + 1] = 0.6f + 0.3f * (1.0f - t);
            pcol[i * 4 + 2] = 0.95f;
            pcol[i * 4 + 3] = 0.35f;
        }

        MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:h.render_format
                                                                                      width:1280
                                                                                     height:720
                                                                                  mipmapped:NO];
        td.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
        td.storageMode = MTLStorageModePrivate;
        h.offscreen_tex = [dev newTextureWithDescriptor:td];
        if (!h.offscreen_tex) {
            fprintf(stderr, "Failed to create particle render target on %s\n", dev.name.UTF8String);
            return 1;
        }

        // Configure MTLCounterSampleBuffer timestamp sampling when supported by the GPU.
        // Apple Silicon limits the timestamp sample buffer to 32768 B (4096 samples = 1024 frames x 4 boundaries).
        for (id<MTLCounterSet> set in dev.counterSets) {
            if ([set.name isEqualToString:MTLCommonCounterSetTimestamp]) {
                MTLCounterSampleBufferDescriptor *csbd = [[MTLCounterSampleBufferDescriptor alloc] init];
                csbd.counterSet = set;
                csbd.storageMode = MTLStorageModeShared;
                csbd.sampleCount = 1024 * 4;
                h.counter_buf = [dev newCounterSampleBufferWithDescriptor:csbd error:&err];
                if (h.counter_buf) {
                    h.use_counter_timestamps = YES;
                    [dev sampleTimestamps:&h.calib_cpu0 gpuTimestamp:&h.calib_gpu0];
                }
                break;
            }
        }

        // Exact correctness readbacks before timed run.
        double reduce_err = 0.0, matmul_err = 0.0;
        uint32_t matmul_ulp = 0;
        uint8_t center_px[4] = {0};
        if (!verify_readbacks(&h, &reduce_err, &matmul_ulp, &matmul_err, center_px)) {
            return 1;
        }
        printf("READBACK PASS: device=\"%s\" tiled_reduce_max_err=%.3e tiled_prefix_sum=exact tiled_matmul_max_err=%.3e (max_ulp=%u) particles_center=[%u,%u,%u,%u]\n",
               dev.name.UTF8String, reduce_err, matmul_err, matmul_ulp,
               center_px[0], center_px[1], center_px[2], center_px[3]);
        fflush(stdout);

        if (verify_only) {
            return 0;
        }

        size_t cap = (size_t)ceil(duration_s * 140.0) + 256;
        double *gpu_ms = calloc(cap, sizeof(double));
        double *cmd_gpu_ms = calloc(cap, sizeof(double));
        double *compute_ms = calloc(cap, sizeof(double));
        double *render_ms = calloc(cap, sizeof(double));
        double *cpu_encode_ms = calloc(cap, sizeof(double));
        double *interval_ms = calloc(cap, sizeof(double));
        if (!gpu_ms || !cmd_gpu_ms || !compute_ms || !render_ms || !cpu_encode_ms || !interval_ms) {
            fprintf(stderr, "OOM allocating timing arrays\n");
            return 1;
        }

        NSInteger max_fps = 0;
        const char *mode_label = "offscreen-paced";
        uint64_t frames = 0, missed_interval = 0, rss_start = 0, rss_end = 0;
        size_t interval_count = 0;
        BOOL failed = NO;
        double actual_duration_s = 0.0;

        malloc_statistics_t zone_before = {0}, zone_after = {0};

        // Install malloc_logger hook before measurement (toggled strictly via g_track_allocs).
        MallocLoggerFn prev_logger = malloc_logger;
        malloc_logger = HostMallocLogger;

        if (use_display) {
            [NSApplication sharedApplication];
            [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
            NSScreen *screen = [NSScreen mainScreen];
            max_fps = screen ? screen.maximumFramesPerSecond : 0;
            if (!screen || max_fps <= 0) {
                fprintf(stderr, "No active display; falling back to headless offscreen-paced mode\n");
                use_display = NO;
            } else {
                mode_label = "displaylink-cametallayer";
                NSRect frame = NSMakeRect(40, 40, 640, 360);
                NSWindow *win = [[NSWindow alloc] initWithContentRect:frame
                                                            styleMask:NSWindowStyleMaskTitled
                                                              backing:NSBackingStoreBuffered
                                                                defer:NO
                                                               screen:screen];
                win.title = @"Slime Metal 3 120Hz Verification";
                win.releasedWhenClosed = NO;
                CAMetalLayer *layer = [CAMetalLayer layer];
                layer.device = dev;
                layer.pixelFormat = h.render_format;
                layer.framebufferOnly = YES;
                layer.displaySyncEnabled = YES;
                layer.drawableSize = CGSizeMake(1280, 720);
                win.contentView.wantsLayer = YES;
                win.contentView.layer = layer;
                [win orderFrontRegardless];

                DisplayRunner runner = {0};
                runner.h = &h;
                runner.layer = layer;
                runner.window = win;
                runner.duration_s = duration_s;
                runner.cap = cap;
                runner.gpu_ms = gpu_ms;
                runner.cmd_gpu_ms = cmd_gpu_ms;
                runner.cpu_encode_ms = cpu_encode_ms;
                runner.interval_ms = interval_ms;
                runner.inflight = dispatch_semaphore_create(3);

                DisplayDelegate *delegate = [[DisplayDelegate alloc] init];
                delegate.runner = &runner;
                CADisplayLink *link = [win displayLinkWithTarget:delegate selector:@selector(onTick:)];
                if (@available(macOS 14.0, *)) {
                    link.preferredFrameRateRange = CAFrameRateRangeMake(120, 120, 120);
                }
                [link addToRunLoop:[NSRunLoop mainRunLoop] forMode:NSRunLoopCommonModes];
                CFRunLoopRun();
                [link invalidate];
                // Drain up to 3 in-flight command buffers and restore semaphore count for libdispatch release.
                for (int i = 0; i < 3; i++) {
                    dispatch_semaphore_wait(runner.inflight, DISPATCH_TIME_FOREVER);
                }
                for (int i = 0; i < 3; i++) {
                    dispatch_semaphore_signal(runner.inflight);
                }
                [win close];
                frames = runner.frames;
                missed_interval = runner.missed_interval;
                interval_count = runner.interval_count;
                rss_start = runner.rss_start;
                rss_end = runner.rss_end;
                zone_before = runner.zone_start;
                zone_after = runner.zone_end;
                failed = runner.failed;
                actual_duration_s = ticks_to_ms(runner.last_cb_ticks - runner.start_ticks) / 1000.0;
            }
        }

        if (!use_display) {
            mode_label = "offscreen-paced";
            dispatch_semaphore_t inflight = dispatch_semaphore_create(3);
            // Warm up 10 frames.
            for (int i = 0; i < 10; i++) {
                @autoreleasepool {
                    id<MTLCommandBuffer> cb = [queue commandBufferWithUnretainedReferences];
                    encode_frame_work(&h, cb, h.offscreen_tex, (float)i * 0.01f, 0, NO);
                    [cb commit];
                    [cb waitUntilCompleted];
                }
            }
            uint64_t period_ticks = ns_to_ticks(8333333ULL);
            uint64_t start = mach_absolute_time();
            uint64_t next_deadline = start + period_ticks;
            uint64_t prev = start;
            rss_start = current_rss_bytes();
            malloc_zone_statistics(malloc_default_zone(), &zone_before);
            g_tracked_thread = pthread_self();
            atomic_store(&g_alloc_calls, 0);
            atomic_store(&g_alloc_bytes, 0);
            atomic_store(&g_track_allocs, 1);

            while (frames < cap) {
                @autoreleasepool {
                    uint64_t now = mach_absolute_time();
                    if (ticks_to_ms(now - start) / 1000.0 >= duration_s) {
                        break;
                    }
                    double dt_ms = ticks_to_ms(now - prev);
                    prev = now;
                    if (frames > 0 && interval_count < cap) {
                        interval_ms[interval_count++] = dt_ms;
                        if (dt_ms > 8.3333333 + 0.5) {
                            missed_interval++;
                        }
                    }
                    dispatch_semaphore_wait(inflight, DISPATCH_TIME_FOREVER);
                    uint64_t enc0 = mach_absolute_time();
                    id<MTLCommandBuffer> cb = [queue commandBufferWithUnretainedReferences];
                    BOOL sample = h.use_counter_timestamps && (frames < 1024);
                    encode_frame_work(&h, cb, h.offscreen_tex, (float)frames * 0.015f,
                                      (uint32_t)(frames < 1024 ? frames : 0), sample);
                    uint64_t enc1 = mach_absolute_time();
                    cpu_encode_ms[frames] = ticks_to_ms(enc1 - enc0);
                    uint64_t slot = frames;
                    double *cmd_arr = cmd_gpu_ms;
                    BOOL *fail_ptr = &failed;
                    [cb addCompletedHandler:^(id<MTLCommandBuffer> completed) {
                        if (completed.error || completed.status != MTLCommandBufferStatusCompleted) {
                            *fail_ptr = YES;
                        } else if (completed.GPUEndTime > completed.GPUStartTime) {
                            cmd_arr[slot] = (completed.GPUEndTime - completed.GPUStartTime) * 1000.0;
                        }
                        dispatch_semaphore_signal(inflight);
                    }];
                    [cb commit];
                    frames++;
                    mach_wait_until(next_deadline);
                    next_deadline += period_ticks;
                }
            }
            atomic_store(&g_track_allocs, 0);
            malloc_zone_statistics(malloc_default_zone(), &zone_after);
            for (int i = 0; i < 3; i++) {
                dispatch_semaphore_wait(inflight, DISPATCH_TIME_FOREVER);
            }
            for (int i = 0; i < 3; i++) {
                dispatch_semaphore_signal(inflight);
            }
            rss_end = current_rss_bytes();
            actual_duration_s = ticks_to_ms(mach_absolute_time() - start) / 1000.0;
        }

        malloc_logger = prev_logger;
        int64_t net_blocks_delta = (int64_t)zone_after.blocks_in_use - (int64_t)zone_before.blocks_in_use;
        int64_t net_bytes_delta = (int64_t)zone_after.size_in_use - (int64_t)zone_before.size_in_use;
        uint64_t alloc_calls = atomic_load(&g_alloc_calls);
        uint64_t alloc_bytes = atomic_load(&g_alloc_bytes);

        size_t counter_count = 0;
        NSUInteger sampled_frames = (NSUInteger)(frames < 1024 ? frames : 1024);
        write_counter_gpu_ms(&h, sampled_frames, gpu_ms, compute_ms, render_ms, &counter_count);

        Stats gpu_cmd_stats = compute_stats(cmd_gpu_ms, (size_t)frames);
        Stats gpu_ctr_stats = compute_stats(gpu_ms, counter_count);
        Stats compute_stats_s = compute_stats(compute_ms, counter_count);
        Stats render_stats_s = compute_stats(render_ms, counter_count);
        Stats enc_stats = compute_stats(cpu_encode_ms, (size_t)frames);
        Stats int_stats = compute_stats(interval_ms, interval_count);

        uint64_t gpu_over_budget = 0;
        for (uint64_t i = 0; i < frames; i++) {
            if (cmd_gpu_ms[i] > 8.3333333) gpu_over_budget++;
        }
        double missed_pct = interval_count ? (100.0 * (double)missed_interval / (double)interval_count) : 0.0;

        NSString *json = [NSString stringWithFormat:
            @"{\n"
             "  \"device\": \"%s\",\n"
             "  \"mode\": \"%s\",\n"
             "  \"display_max_fps\": %ld,\n"
             "  \"duration_s\": %.3f,\n"
             "  \"frames\": %llu,\n"
             "  \"avg_fps\": %.2f,\n"
             "  \"timestamp_source\": \"%s\",\n"
             "  \"counter_samples\": %zu,\n"
             "  \"gpu_cmd_ms\": {\"p50\": %.4f, \"p95\": %.4f, \"p99\": %.4f, \"max\": %.4f},\n"
             "  \"gpu_counter_total_ms\": {\"p50\": %.4f, \"p95\": %.4f, \"p99\": %.4f, \"max\": %.4f},\n"
             "  \"gpu_counter_compute_ms\": {\"p50\": %.4f, \"p95\": %.4f, \"p99\": %.4f, \"max\": %.4f},\n"
             "  \"gpu_counter_render_ms\": {\"p50\": %.4f, \"p95\": %.4f, \"p99\": %.4f, \"max\": %.4f},\n"
             "  \"cpu_encode_ms\": {\"p50\": %.4f, \"p95\": %.4f, \"p99\": %.4f, \"max\": %.4f},\n"
             "  \"frame_interval_ms\": {\"p50\": %.4f, \"p95\": %.4f, \"p99\": %.4f, \"max\": %.4f},\n"
             "  \"gpu_over_8_33ms\": %llu,\n"
             "  \"missed_interval_frames\": %llu,\n"
             "  \"missed_interval_pct\": %.3f,\n"
             "  \"readback\": {\"tiled_reduce_max_err\": %.3e, \"tiled_prefix_sum_exact\": true, \"tiled_matmul_max_err\": %.3e, \"tiled_matmul_max_ulp\": %u, \"particles_center_rgba\": [%u,%u,%u,%u]},\n"
             "  \"gpu_resource_allocs_per_frame\": 0,\n"
             "  \"host_thread_malloc_calls_incl_objc_frameworks\": %llu,\n"
             "  \"host_thread_malloc_bytes_incl_objc_frameworks\": %llu,\n"
             "  \"host_zone_net_blocks_delta\": %lld,\n"
             "  \"host_zone_net_bytes_delta\": %lld,\n"
             "  \"rss_start_bytes\": %llu,\n"
             "  \"rss_end_bytes\": %llu\n"
             "}\n",
            dev.name.UTF8String,
            mode_label,
            (long)max_fps,
            actual_duration_s,
            (unsigned long long)frames,
            actual_duration_s > 0.0 ? (double)frames / actual_duration_s : 0.0,
            h.use_counter_timestamps ? "MTLCounterSampleBuffer+GPUStartEnd" : "GPUStartEnd",
            counter_count,
            gpu_cmd_stats.p50, gpu_cmd_stats.p95, gpu_cmd_stats.p99, gpu_cmd_stats.max,
            gpu_ctr_stats.p50, gpu_ctr_stats.p95, gpu_ctr_stats.p99, gpu_ctr_stats.max,
            compute_stats_s.p50, compute_stats_s.p95, compute_stats_s.p99, compute_stats_s.max,
            render_stats_s.p50, render_stats_s.p95, render_stats_s.p99, render_stats_s.max,
            enc_stats.p50, enc_stats.p95, enc_stats.p99, enc_stats.max,
            int_stats.p50, int_stats.p95, int_stats.p99, int_stats.max,
            (unsigned long long)gpu_over_budget,
            (unsigned long long)missed_interval,
            missed_pct,
            reduce_err,
            matmul_err,
            matmul_ulp,
            center_px[0], center_px[1], center_px[2], center_px[3],
            (unsigned long long)alloc_calls,
            (unsigned long long)alloc_bytes,
            (long long)net_blocks_delta,
            (long long)net_bytes_delta,
            (unsigned long long)rss_start,
            (unsigned long long)rss_end
        ];
        printf("%s", json.UTF8String);
        if (json_out) {
            [json writeToFile:json_out atomically:YES encoding:NSUTF8StringEncoding error:nil];
        }

        free(gpu_ms);
        free(cmd_gpu_ms);
        free(compute_ms);
        free(render_ms);
        free(cpu_encode_ms);
        free(interval_ms);
        return failed ? 1 : 0;
    }
}
