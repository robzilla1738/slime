/*
 * Direct Apple Metal native runtime for Slime (`slime-gpu` G06).
 * Zero third-party dependencies. Uses Foundation + Metal directly via ARC.
 *
 * Features exercised on physical Apple Silicon / Metal hardware:
 *   - Device probe (name, vendor, family/arch, driver version, limits, features)
 *   - Multi-queue command execution (`SLIME_GPU_MAX_QUEUES`) with `MTLEvent` fences
 *   - Buffer allocation with deferred release via `addCompletedHandler:`
 *   - Direct MSL compilation with strict error propagation (zero CPU fallback)
 *   - Direct & indirect compute dispatch (`dispatchThreadgroupsWithIndirectBuffer:`)
 *   - Async fence polling (`POLL`) and blocking wait (`WAIT`)
 *   - Hardware GPU timestamps (`cb.GPUStartTime` / `cb.GPUEndTime`)
 *   - Writable 2D storage textures (`r32uint`, `r32float`, `rgba8unorm`, `rgba32float`)
 *   - Offscreen render pass (`RENDER_QUAD`) reading back RGBA8 pixels
 *   - Explicit fault injection (`queue_fault`, `device_lost`) and `RECOVER`
 */

#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "slime_gpu_rt.h"

typedef struct {
    int alive;
    uint32_t id;
    uint64_t bytes;
    uint32_t usage;
    id<MTLBuffer> buf;
} BufSlot;

typedef struct {
    int alive;
    uint32_t id;
    uint32_t width;
    uint32_t height;
    char format[32];
    id<MTLTexture> tex;
} TexSlot;

typedef struct {
    int alive;
    uint32_t id;
    uint32_t tx, ty, tz;
    uint32_t tg_count;
    uint32_t tg_indices[16];
    NSUInteger tg_sizes[16];
    char entry[128];
    id<MTLComputePipelineState> pso;
} PipeSlot;

@interface SlimeFenceState : NSObject {
@public
    int completed;
    int faulted;
    uint64_t gpu_ns;
    char error[256];
}
@end

@implementation SlimeFenceState
@end

typedef struct {
    int active;
    uint32_t qidx;
    uint64_t fence;
    SlimeFenceState *state;
    id<MTLCommandBuffer> cb;
} FenceSlot;

static BufSlot g_bufs[SLIME_GPU_MAX_BUFFERS];
static TexSlot g_texs[SLIME_GPU_MAX_TEXTURES];
static PipeSlot g_pipes[SLIME_GPU_MAX_PIPELINES];
static FenceSlot g_fences[SLIME_GPU_MAX_FENCES];

static id<MTLDevice> g_dev = nil;
static id<MTLCommandQueue> g_queues[SLIME_GPU_MAX_QUEUES];
static id<MTLEvent> g_events[SLIME_GPU_MAX_QUEUES];
static uint64_t g_next_fence = 1;
static int g_device_lost = 0;
static int g_inject_queue_fault = 0;
static uint64_t g_epoch = 1;

static int read_exact(void *dst, size_t n) {
    uint8_t *p = (uint8_t *)dst;
    size_t got = 0;
    while (got < n) {
        size_t r = fread(p + got, 1, n - got, stdin);
        if (r == 0) return 0;
        got += r;
    }
    return 1;
}

static void json_escape_print(const char *s) {
    for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
        if (*p == '"' || *p == '\\') { putchar('\\'); putchar(*p); }
        else if (*p == '\n') fputs("\\n", stdout);
        else if (*p == '\r') fputs("\\r", stdout);
        else if (*p < 0x20) printf("\\u%04x", *p);
        else putchar(*p);
    }
}

static void reply_err(const char *code, const char *msg) {
    fputs("ERR ", stdout);
    fputs(code, stdout);
    putchar(' ');
    for (const unsigned char *p = (const unsigned char *)msg; *p; p++) {
        putchar((*p == '\n' || *p == '\r') ? ' ' : (int)*p);
    }
    putchar('\n');
    fflush(stdout);
}

static BufSlot *find_buf(uint32_t id) {
    for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) {
        if (g_bufs[i].alive && g_bufs[i].id == id) return &g_bufs[i];
    }
    return NULL;
}

static TexSlot *find_tex(uint32_t id) {
    for (int i = 0; i < SLIME_GPU_MAX_TEXTURES; i++) {
        if (g_texs[i].alive && g_texs[i].id == id) return &g_texs[i];
    }
    return NULL;
}

static PipeSlot *find_pipe(uint32_t id) {
    for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) {
        if (g_pipes[i].alive && g_pipes[i].id == id) return &g_pipes[i];
    }
    return NULL;
}

static FenceSlot *find_fence(uint64_t f) {
    for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) {
        if (g_fences[i].active && g_fences[i].fence == f) return &g_fences[i];
    }
    return NULL;
}

static void reset_resources(void) {
    for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) { g_bufs[i].alive = 0; g_bufs[i].buf = nil; }
    for (int i = 0; i < SLIME_GPU_MAX_TEXTURES; i++) { g_texs[i].alive = 0; g_texs[i].tex = nil; }
    for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) { g_pipes[i].alive = 0; g_pipes[i].pso = nil; }
    for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) {
        g_fences[i].active = 0;
        g_fences[i].cb = nil;
        g_fences[i].state = nil;
    }
}

static int init_queues(void) {
    for (int i = 0; i < SLIME_GPU_MAX_QUEUES; i++) {
        g_queues[i] = [g_dev newCommandQueue];
        g_events[i] = [g_dev newEvent];
        if (!g_queues[i] || !g_events[i]) return 0;
    }
    return 1;
}

static void handle_probe(void) {
    const char *name = g_dev.name ? g_dev.name.UTF8String : "Apple Metal Device";
    const char *dev_class = g_dev.hasUnifiedMemory ? "INTEGRATED_GPU" : "DISCRETE_GPU";
    const char *arch = "metal";
    const char *driver = "Metal 3";
    if ([g_dev supportsFamily:MTLGPUFamilyApple9]) arch = "apple9";
    else if ([g_dev supportsFamily:MTLGPUFamilyApple8]) arch = "apple8";
    else if ([g_dev supportsFamily:MTLGPUFamilyApple7]) arch = "apple7";
    // Check Metal 4 availability safely via runtime OS version.
    NSOperatingSystemVersion osver = [[NSProcessInfo processInfo] operatingSystemVersion];
    if (osver.majorVersion >= 26) driver = "Metal 4";

    int has_simd = [g_dev supportsFamily:MTLGPUFamilyApple7];
    int has_matrix = [g_dev supportsFamily:MTLGPUFamilyApple7];
    uint64_t max_buf = (uint64_t)g_dev.maxBufferLength;
    uint64_t max_wg_mem = (uint64_t)g_dev.maxThreadgroupMemoryLength;
    uint64_t max_threads_x = (uint64_t)g_dev.maxThreadsPerThreadgroup.width;
    uint64_t max_threads_y = (uint64_t)g_dev.maxThreadsPerThreadgroup.height;
    uint64_t max_threads_z = (uint64_t)g_dev.maxThreadsPerThreadgroup.depth;

    fputs("OK {\"backend\":\"metal\",\"device_name\":\"", stdout);
    json_escape_print(name);
    printf("\",\"vendor\":\"Apple\",\"vendor_id\":4203,\"device_id\":0,"
           "\"architecture\":\"%s\",\"driver_version\":\"%s\",\"device_class\":\"%s\","
           "\"epoch\":%" PRIu64 ","
           "\"max_buffer_bytes\":%" PRIu64 ",\"max_workgroup_storage_bytes\":%" PRIu64 ","
           "\"max_workgroup_x\":%" PRIu64 ",\"max_workgroup_y\":%" PRIu64 ",\"max_workgroup_z\":%" PRIu64 ","
           "\"max_queues\":%d,\"subgroup_size\":%d,"
           "\"features\":[\"storage_atomics_u32\",\"storage_atomics_i32\",\"half_float\","
           "\"storage_textures\",\"indirect_dispatch\",\"async_readback\",\"timestamp_query\",\"multi_queue\"%s%s]}\n",
           arch, driver, dev_class, g_epoch,
           max_buf, max_wg_mem, max_threads_x, max_threads_y, max_threads_z,
           SLIME_GPU_MAX_QUEUES, has_simd ? 32 : 0,
           has_simd ? ",\"subgroups\",\"subgroup_ballot\",\"subgroup_arithmetic\",\"subgroup_shuffle\"" : "",
           has_matrix ? ",\"matrix_units\"" : "");
    fflush(stdout);
}

static size_t tex_bpp(const char *fmt) {
    if (strcmp(fmt, "rgba32float") == 0) return 16;
    return 4;
}

static MTLPixelFormat parse_pixel_format(const char *fmt) {
    if (strcmp(fmt, "r32uint") == 0) return MTLPixelFormatR32Uint;
    if (strcmp(fmt, "r32sint") == 0) return MTLPixelFormatR32Sint;
    if (strcmp(fmt, "r32float") == 0) return MTLPixelFormatR32Float;
    if (strcmp(fmt, "rgba8unorm") == 0) return MTLPixelFormatRGBA8Unorm;
    if (strcmp(fmt, "rgba32float") == 0) return MTLPixelFormatRGBA32Float;
    return MTLPixelFormatInvalid;
}

int main(void) {
    @autoreleasepool {
        g_dev = MTLCreateSystemDefaultDevice();
        if (!g_dev) {
            reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no Apple Metal device available");
            return 2;
        }
        if (!init_queues()) {
            reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "failed creating Metal command queues");
            return 3;
        }

        char line[65536];
        while (fgets(line, sizeof(line), stdin)) {
            size_t line_len = strlen(line);
            if (line_len == sizeof(line) - 1 && line[line_len - 1] != '\n') {
                int ch;
                while ((ch = fgetc(stdin)) != '\n' && ch != EOF) {}
                reply_err(SLIME_GPU_ERR_UNSUPPORTED, "command line exceeds 65536-byte protocol limit");
                continue;
            }
            char cmd[64];
            if (sscanf(line, "%63s", cmd) != 1) continue;

            if (strcmp(cmd, "QUIT") == 0) {
                reset_resources();
                puts("OK bye");
                fflush(stdout);
                return 0;
            }
            if (strcmp(cmd, "PROBE") == 0) {
                handle_probe();
                continue;
            }
            if (strcmp(cmd, "FAULT") == 0) {
                char mode[64] = {0};
                sscanf(line, "%*s %63s", mode);
                if (strcmp(mode, "queue_fault") == 0) g_inject_queue_fault = 1;
                else if (strcmp(mode, "device_lost") == 0) g_device_lost = 1;
                else if (strcmp(mode, "clear") == 0) { g_inject_queue_fault = 0; g_device_lost = 0; }
                puts("OK fault_updated");
                fflush(stdout);
                continue;
            }
            if (strcmp(cmd, "RECOVER") == 0) {
                reset_resources();
                g_device_lost = 0;
                g_inject_queue_fault = 0;
                g_epoch++;
                if (!init_queues()) {
                    g_device_lost = 1;
                    reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "failed recreating Metal command queues during RECOVER");
                    continue;
                }
                printf("OK {\"epoch\":%" PRIu64 "}\n", g_epoch);
                fflush(stdout);
                continue;
            }
            if (g_device_lost) {
                reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER");
                continue;
            }

            if (strcmp(cmd, "ALLOC") == 0) {
                uint32_t rid = 0, usage = 0;
                uint64_t bytes = 0;
                if (sscanf(line, "%*s %u %" SCNu64 " %u", &rid, &bytes, &usage) != 3) {
                    reply_err(SLIME_GPU_ERR_SHADER, "bad ALLOC syntax");
                    continue;
                }
                if (bytes == 0) bytes = 4;
                if (bytes > (uint64_t)g_dev.maxBufferLength) {
                    reply_err(SLIME_GPU_ERR_OOM, "buffer exceeds MTLDevice.maxBufferLength");
                    continue;
                }
                int slot = -1;
                for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) {
                    if (!g_bufs[i].alive) { slot = i; break; }
                }
                if (slot < 0) { reply_err(SLIME_GPU_ERR_OOM, "buffer slot table full"); continue; }
                id<MTLBuffer> buf = [g_dev newBufferWithLength:(NSUInteger)bytes
                                                       options:MTLResourceStorageModeShared];
                if (!buf) { reply_err(SLIME_GPU_ERR_OOM, "newBufferWithLength returned nil"); continue; }
                memset(buf.contents, 0, (size_t)bytes);
                g_bufs[slot].alive = 1;
                g_bufs[slot].id = rid;
                g_bufs[slot].bytes = bytes;
                g_bufs[slot].usage = usage;
                g_bufs[slot].buf = buf;
                printf("OK {\"allocated\":%" PRIu64 "}\n", bytes);
                fflush(stdout);
                continue;
            }

            if (strcmp(cmd, "FREE") == 0) {
                uint32_t id = 0;
                sscanf(line, "%*s %u", &id);
                BufSlot *b = find_buf(id);
                if (!b) { reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); continue; }
                b->alive = 0;
                b->buf = nil; // ARC defers dealloc while any MTLCommandBuffer retains it.
                puts("OK freed");
                fflush(stdout);
                continue;
            }

            if (strcmp(cmd, "WRITE") == 0) {
                uint32_t id = 0;
                uint64_t off = 0, len = 0;
                if (sscanf(line, "%*s %u %" SCNu64 " %" SCNu64, &id, &off, &len) != 3) {
                    reply_err(SLIME_GPU_ERR_SHADER, "bad WRITE syntax");
                    continue;
                }
                uint8_t *tmp = len > 0 ? (uint8_t *)malloc((size_t)len) : NULL;
                if (len > 0 && (!tmp || !read_exact(tmp, (size_t)len))) {
                    free(tmp);
                    reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "short stdin payload in WRITE");
                    continue;
                }
                BufSlot *b = find_buf(id);
                if (!b) { free(tmp); reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); continue; }
                if (off > b->bytes || len > b->bytes - off) {
                    free(tmp);
                    reply_err(SLIME_GPU_ERR_SHADER, "WRITE range out of bounds");
                    continue;
                }
                if (len > 0) memcpy((uint8_t *)b->buf.contents + off, tmp, (size_t)len);
                free(tmp);
                puts("OK written");
                fflush(stdout);
                continue;
            }

            if (strcmp(cmd, "READ") == 0) {
                uint32_t id = 0;
                uint64_t off = 0, len = 0;
                if (sscanf(line, "%*s %u %" SCNu64 " %" SCNu64, &id, &off, &len) != 3) {
                    reply_err(SLIME_GPU_ERR_SHADER, "bad READ syntax");
                    continue;
                }
                BufSlot *b = find_buf(id);
                if (!b) { reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); continue; }
                if (off > b->bytes || len > b->bytes - off) {
                    reply_err(SLIME_GPU_ERR_SHADER, "READ range out of bounds");
                    continue;
                }
                printf("OK %" PRIu64 "\n", len);
                if (len > 0) fwrite((const uint8_t *)b->buf.contents + off, 1, (size_t)len, stdout);
                fflush(stdout);
                continue;
            }

            if (strcmp(cmd, "CREATE_TEX") == 0) {
                uint32_t rid = 0, w = 0, h = 0;
                char fmt[32] = {0};
                if (sscanf(line, "%*s %u %u %u %31s", &rid, &w, &h, fmt) != 4) {
                    reply_err(SLIME_GPU_ERR_SHADER, "bad CREATE_TEX syntax");
                    continue;
                }
                MTLPixelFormat pfmt = parse_pixel_format(fmt);
                if (pfmt == MTLPixelFormatInvalid || w == 0 || h == 0) {
                    reply_err(SLIME_GPU_ERR_UNSUPPORTED, "unsupported texture format or zero size");
                    continue;
                }
                int slot = -1;
                for (int i = 0; i < SLIME_GPU_MAX_TEXTURES; i++) {
                    if (!g_texs[i].alive) { slot = i; break; }
                }
                if (slot < 0) { reply_err(SLIME_GPU_ERR_OOM, "texture table full"); continue; }
                MTLTextureDescriptor *td = [MTLTextureDescriptor
                    texture2DDescriptorWithPixelFormat:pfmt width:w height:h mipmapped:NO];
                td.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
                td.storageMode = MTLStorageModeShared;
                id<MTLTexture> tex = [g_dev newTextureWithDescriptor:td];
                if (!tex) { reply_err(SLIME_GPU_ERR_OOM, "newTextureWithDescriptor returned nil"); continue; }
                g_texs[slot].alive = 1;
                g_texs[slot].id = rid;
                g_texs[slot].width = w;
                g_texs[slot].height = h;
                strncpy(g_texs[slot].format, fmt, sizeof(g_texs[slot].format) - 1);
                g_texs[slot].tex = tex;
                puts("OK texture_created");
                fflush(stdout);
                continue;
            }

            if (strcmp(cmd, "READ_TEX") == 0) {
                uint32_t id = 0;
                sscanf(line, "%*s %u", &id);
                TexSlot *t = find_tex(id);
                if (!t) { reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown texture id"); continue; }
                size_t bpp = tex_bpp(t->format);
                size_t row = (size_t)t->width * bpp;
                size_t total = row * (size_t)t->height;
                uint8_t *buf = (uint8_t *)malloc(total);
                if (!buf) { reply_err(SLIME_GPU_ERR_OOM, "host readback malloc failed"); continue; }
                [t->tex getBytes:buf bytesPerRow:row fromRegion:MTLRegionMake2D(0, 0, t->width, t->height) mipmapLevel:0];
                printf("OK %zu\n", total);
                fwrite(buf, 1, total, stdout);
                fflush(stdout);
                free(buf);
                continue;
            }

            if (strcmp(cmd, "COMPILE") == 0) {
                uint32_t pid = 0, tx = 1, ty = 1, tz = 1, elen = 0, slen = 0;
                if (sscanf(line, "%*s %u %u %u %u %u %u", &pid, &tx, &ty, &tz, &elen, &slen) != 6) {
                    reply_err(SLIME_GPU_ERR_SHADER, "bad COMPILE syntax");
                    continue;
                }
                char *entry = (char *)calloc(1, (size_t)elen + 1);
                char *src = (char *)calloc(1, (size_t)slen + 1);
                if (!entry || !src || !read_exact(entry, elen) || !read_exact(src, slen)) {
                    free(entry); free(src);
                    reply_err(SLIME_GPU_ERR_SHADER, "short payload in COMPILE");
                    continue;
                }
                NSString *ns_src = [[NSString alloc] initWithBytes:src length:slen encoding:NSUTF8StringEncoding];
                NSString *ns_entry = [[NSString alloc] initWithBytes:entry length:elen encoding:NSUTF8StringEncoding];
                free(src);
                NSError *err = nil;
                id<MTLLibrary> lib = [g_dev newLibraryWithSource:ns_src options:nil error:&err];
                if (!lib) {
                    const char *msg = err ? err.localizedDescription.UTF8String : "MSL compile failed";
                    free(entry);
                    reply_err(SLIME_GPU_ERR_SHADER, msg);
                    continue;
                }
                id<MTLFunction> fn = [lib newFunctionWithName:ns_entry];
                if (!fn) {
                    free(entry);
                    reply_err(SLIME_GPU_ERR_SHADER, "MSL entry function not found");
                    continue;
                }
                MTLComputePipelineReflection *refl = nil;
                id<MTLComputePipelineState> pso = [g_dev
                    newComputePipelineStateWithFunction:fn
                                                options:MTLPipelineOptionBindingInfo
                                             reflection:&refl
                                                  error:&err];
                if (!pso) {
                    const char *msg = err ? err.localizedDescription.UTF8String : "PSO creation failed";
                    free(entry);
                    reply_err(SLIME_GPU_ERR_SHADER, msg);
                    continue;
                }
                int slot = -1;
                for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) {
                    if (!g_pipes[i].alive) { slot = i; break; }
                }
                if (slot < 0) { free(entry); reply_err(SLIME_GPU_ERR_OOM, "pipeline table full"); continue; }
                g_pipes[slot].alive = 1;
                g_pipes[slot].id = pid;
                g_pipes[slot].tx = tx;
                g_pipes[slot].ty = ty;
                g_pipes[slot].tz = tz;
                g_pipes[slot].tg_count = 0;
                if (refl) {
                    for (id<MTLBinding> b in refl.bindings) {
                        if (b.type == MTLBindingTypeThreadgroupMemory && g_pipes[slot].tg_count < 16) {
                            id<MTLThreadgroupBinding> tb = (id<MTLThreadgroupBinding>)b;
                            NSUInteger align = tb.threadgroupMemoryAlignment > 0 ? tb.threadgroupMemoryAlignment : 16;
                            NSUInteger sz = tb.threadgroupMemoryDataSize > 0 ? tb.threadgroupMemoryDataSize : 16;
                            sz = ((sz + align - 1) / align) * align;
                            if (sz < 16) sz = 16;
                            uint32_t idx = g_pipes[slot].tg_count++;
                            g_pipes[slot].tg_indices[idx] = (uint32_t)tb.index;
                            g_pipes[slot].tg_sizes[idx] = sz;
                        }
                    }
                }
                strncpy(g_pipes[slot].entry, entry, sizeof(g_pipes[slot].entry) - 1);
                g_pipes[slot].pso = pso;
                free(entry);
                printf("OK {\"pipeline_id\":%u,\"max_threads\":%lu}\n",
                       pid, (unsigned long)pso.maxTotalThreadsPerThreadgroup);
                fflush(stdout);
                continue;
            }

            if (strcmp(cmd, "DISPATCH") == 0) {
                if (g_inject_queue_fault) {
                    g_inject_queue_fault = 0;
                    reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected Metal queue fault");
                    continue;
                }
                char *p = line + strlen(cmd);
                int indirect = (int)strtol(p, &p, 10);
                int async_mode = (int)strtol(p, &p, 10);
                uint32_t qidx = (uint32_t)strtoul(p, &p, 10);
                uint32_t pipe_id = (uint32_t)strtoul(p, &p, 10);
                uint64_t g0 = strtoull(p, &p, 10);
                uint64_t g1 = strtoull(p, &p, 10);
                uint64_t g2 = strtoull(p, &p, 10);
                uint32_t nbufs = (uint32_t)strtoul(p, &p, 10);
                uint32_t ntexs = (uint32_t)strtoul(p, &p, 10);
                uint32_t nwaits = (uint32_t)strtoul(p, &p, 10);
                if (qidx >= SLIME_GPU_MAX_QUEUES) {
                    reply_err(SLIME_GPU_ERR_UNSUPPORTED, "queue index out of range");
                    continue;
                }
                if (nbufs > 30) {
                    reply_err(SLIME_GPU_ERR_UNSUPPORTED, "buffer binding count exceeds Metal limit (30)");
                    continue;
                }
                if (ntexs > 32) {
                    reply_err(SLIME_GPU_ERR_UNSUPPORTED, "texture binding count exceeds Metal limit (32)");
                    continue;
                }
                if (nwaits > 64) {
                    reply_err(SLIME_GPU_ERR_UNSUPPORTED, "wait fence count exceeds Metal limit (64)");
                    continue;
                }
                PipeSlot *ps = find_pipe(pipe_id);
                if (!ps) { reply_err(SLIME_GPU_ERR_SHADER, "unknown pipeline id"); continue; }

                id<MTLCommandBuffer> cb = [g_queues[qidx] commandBuffer];
                if (!cb) { reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "commandBuffer returned nil"); continue; }

                // Protocol order (`slime_gpu_rt.h`): bindings, then textures, then wait fences.
                int bad = 0;
                uint32_t buf_ids[30];
                uint64_t buf_offs[30];
                uint32_t tex_ids[32];
                uint64_t wait_fences[64];
                for (uint32_t i = 0; i < nbufs; i++) {
                    uint32_t bid = (uint32_t)strtoul(p, &p, 10);
                    if (*p == ':') p++;
                    uint64_t off = strtoull(p, &p, 10);
                    buf_ids[i] = bid;
                    buf_offs[i] = off;
                }
                for (uint32_t i = 0; i < ntexs; i++) {
                    tex_ids[i] = (uint32_t)strtoul(p, &p, 10);
                }
                for (uint32_t i = 0; i < nwaits; i++) {
                    wait_fences[i] = strtoull(p, &p, 10);
                }

                // Cross-queue event waits before encoding work.
                for (uint32_t i = 0; i < nwaits; i++) {
                    FenceSlot *fs = find_fence(wait_fences[i]);
                    if (fs && fs->state && !__atomic_load_n(&fs->state->completed, __ATOMIC_ACQUIRE)) {
                        [cb encodeWaitForEvent:g_events[fs->qidx] value:wait_fences[i]];
                    }
                }

                id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
                [enc setComputePipelineState:ps->pso];

                uint32_t sizes[30];
                memset(sizes, 0, sizeof(sizes));
                for (uint32_t i = 0; i < nbufs; i++) {
                    BufSlot *bs = find_buf(buf_ids[i]);
                    if (!bs || buf_offs[i] > bs->bytes) {
                        reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid buffer binding");
                        bad = 1;
                        break;
                    }
                    [enc setBuffer:bs->buf offset:(NSUInteger)buf_offs[i] atIndex:i];
                    sizes[i] = (uint32_t)(bs->bytes - buf_offs[i]);
                }
                if (bad) { [enc endEncoding]; continue; }
                // Populate Naga's runtime-array sizes buffer at slot 30.
                [enc setBytes:sizes length:sizeof(sizes) atIndex:30];

                // Allocate any MSL threadgroup-memory parameter buffers from reflection.
                for (uint32_t i = 0; i < ps->tg_count; i++) {
                    [enc setThreadgroupMemoryLength:ps->tg_sizes[i] atIndex:ps->tg_indices[i]];
                }

                for (uint32_t i = 0; i < ntexs; i++) {
                    TexSlot *ts = find_tex(tex_ids[i]);
                    if (!ts) {
                        reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid texture binding");
                        bad = 1;
                        break;
                    }
                    [enc setTexture:ts->tex atIndex:i];
                }
                if (bad) { [enc endEncoding]; continue; }

                MTLSize tpg = MTLSizeMake(ps->tx, ps->ty, ps->tz);
                if (indirect) {
                    BufSlot *args = find_buf((uint32_t)g0);
                    if (!args || g1 + 12 > args->bytes) {
                        [enc endEncoding];
                        reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid indirect args buffer");
                        continue;
                    }
                    [enc dispatchThreadgroupsWithIndirectBuffer:args->buf
                                           indirectBufferOffset:(NSUInteger)g1
                                          threadsPerThreadgroup:tpg];
                } else {
                    [enc dispatchThreadgroups:MTLSizeMake((NSUInteger)g0, (NSUInteger)g1, (NSUInteger)g2)
                        threadsPerThreadgroup:tpg];
                }
                [enc endEncoding];

                uint64_t fence = g_next_fence++;
                int fslot = -1;
                for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) {
                    if (!g_fences[i].active) { fslot = i; break; }
                }
                if (fslot < 0) {
                    // Reclaim oldest completed slot; heap-allocated SlimeFenceState avoids handler races.
                    for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) {
                        if (g_fences[i].state && __atomic_load_n(&g_fences[i].state->completed, __ATOMIC_ACQUIRE)) {
                            fslot = i;
                            g_fences[i].cb = nil;
                            g_fences[i].state = nil;
                            break;
                        }
                    }
                }
                if (fslot < 0) { reply_err(SLIME_GPU_ERR_OOM, "fence table full"); continue; }

                SlimeFenceState *st = [[SlimeFenceState alloc] init];
                st->completed = 0;
                st->faulted = 0;
                st->gpu_ns = 0;
                st->error[0] = '\0';
                g_fences[fslot].active = 1;
                g_fences[fslot].qidx = qidx;
                g_fences[fslot].fence = fence;
                g_fences[fslot].state = st;
                g_fences[fslot].cb = cb;

                [cb encodeSignalEvent:g_events[qidx] value:fence];
                if (async_mode) {
                    // Capture heap-allocated `st` so slot reuse or RECOVER can never race the callback.
                    [cb addCompletedHandler:^(id<MTLCommandBuffer> done) {
                        if (done.status == MTLCommandBufferStatusError) {
                            const char *msg = done.error ? done.error.localizedDescription.UTF8String : "Metal execution error";
                            strncpy(st->error, msg, sizeof(st->error) - 1);
                            __atomic_store_n(&st->faulted, 1, __ATOMIC_RELEASE);
                        }
                        double dt = done.GPUEndTime - done.GPUStartTime;
                        if (dt > 0.0) {
                            st->gpu_ns = (uint64_t)(dt * 1.0e9);
                        }
                        __atomic_store_n(&st->completed, 1, __ATOMIC_RELEASE);
                    }];
                    [cb commit];
                    printf("OK {\"fence\":%" PRIu64 "}\n", fence);
                } else {
                    // Sync mode skips addCompletedHandler entirely and inspects `cb` after waitUntilCompleted.
                    [cb commit];
                    [cb waitUntilCompleted];
                    if (cb.status == MTLCommandBufferStatusError) {
                        const char *emsg = cb.error ? cb.error.localizedDescription.UTF8String : "Metal queue error";
                        g_fences[fslot].active = 0;
                        g_fences[fslot].cb = nil;
                        g_fences[fslot].state = nil;
                        reply_err(SLIME_GPU_ERR_QUEUE_FAULT, emsg);
                        continue;
                    }
                    double dt = cb.GPUEndTime - cb.GPUStartTime;
                    uint64_t ns = dt > 0.0 ? (uint64_t)(dt * 1.0e9) : 0;
                    st->gpu_ns = ns;
                    __atomic_store_n(&st->completed, 1, __ATOMIC_RELEASE);
                    g_fences[fslot].cb = nil;
                    printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", fence, ns);
                }
                fflush(stdout);
                continue;
            }

            if (strcmp(cmd, "POLL") == 0) {
                uint64_t f = 0;
                sscanf(line, "%*s %" SCNu64, &f);
                FenceSlot *fs = find_fence(f);
                if (!fs || !fs->state) { reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); continue; }
                if (!__atomic_load_n(&fs->state->completed, __ATOMIC_ACQUIRE)) {
                    puts("OK {\"done\":false}");
                } else if (__atomic_load_n(&fs->state->faulted, __ATOMIC_ACQUIRE)) {
                    reply_err(SLIME_GPU_ERR_QUEUE_FAULT, fs->state->error[0] ? fs->state->error : "Metal fault");
                    continue;
                } else {
                    printf("OK {\"done\":true,\"gpu_ns\":%" PRIu64 "}\n", fs->state->gpu_ns);
                }
                fflush(stdout);
                continue;
            }

            if (strcmp(cmd, "WAIT") == 0) {
                uint64_t f = 0;
                sscanf(line, "%*s %" SCNu64, &f);
                FenceSlot *fs = find_fence(f);
                if (!fs || !fs->state) { reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); continue; }
                id<MTLCommandBuffer> cb = fs->cb;
                if (cb) [cb waitUntilCompleted];
                if ((cb && cb.status == MTLCommandBufferStatusError) ||
                    __atomic_load_n(&fs->state->faulted, __ATOMIC_ACQUIRE)) {
                    const char *emsg = fs->state->error[0] ? fs->state->error
                        : (cb && cb.error ? cb.error.localizedDescription.UTF8String : "Metal fault");
                    fs->cb = nil;
                    reply_err(SLIME_GPU_ERR_QUEUE_FAULT, emsg);
                    continue;
                }
                if (cb) {
                    double dt = cb.GPUEndTime - cb.GPUStartTime;
                    if (dt > 0.0) fs->state->gpu_ns = (uint64_t)(dt * 1.0e9);
                    fs->cb = nil;
                }
                __atomic_store_n(&fs->state->completed, 1, __ATOMIC_RELEASE);
                printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", f, fs->state->gpu_ns);
                fflush(stdout);
                continue;
            }

            if (strcmp(cmd, "RENDER_QUAD") == 0) {
                uint32_t w = 0, h = 0, vlen = 0, flen = 0, slen = 0;
                if (sscanf(line, "%*s %u %u %u %u %u", &w, &h, &vlen, &flen, &slen) != 5 || w == 0 || h == 0) {
                    reply_err(SLIME_GPU_ERR_SHADER, "bad RENDER_QUAD syntax");
                    continue;
                }
                char *vs = (char *)calloc(1, (size_t)vlen + 1);
                char *fs = (char *)calloc(1, (size_t)flen + 1);
                char *src = (char *)calloc(1, (size_t)slen + 1);
                if (!vs || !fs || !src || !read_exact(vs, vlen) || !read_exact(fs, flen) || !read_exact(src, slen)) {
                    free(vs); free(fs); free(src);
                    reply_err(SLIME_GPU_ERR_SHADER, "short payload in RENDER_QUAD");
                    continue;
                }
                NSError *err = nil;
                NSString *ns_src = [[NSString alloc] initWithBytes:src length:slen encoding:NSUTF8StringEncoding];
                id<MTLLibrary> lib = [g_dev newLibraryWithSource:ns_src options:nil error:&err];
                free(src);
                if (!lib) {
                    free(vs); free(fs);
                    reply_err(SLIME_GPU_ERR_SHADER, err ? err.localizedDescription.UTF8String : "MSL render compile failed");
                    continue;
                }
                id<MTLFunction> vfn = [lib newFunctionWithName:[[NSString alloc] initWithBytes:vs length:vlen encoding:NSUTF8StringEncoding]];
                id<MTLFunction> ffn = [lib newFunctionWithName:[[NSString alloc] initWithBytes:fs length:flen encoding:NSUTF8StringEncoding]];
                free(vs); free(fs);
                if (!vfn || !ffn) {
                    reply_err(SLIME_GPU_ERR_SHADER, "render entry point not found");
                    continue;
                }
                MTLRenderPipelineDescriptor *rpd = [[MTLRenderPipelineDescriptor alloc] init];
                rpd.vertexFunction = vfn;
                rpd.fragmentFunction = ffn;
                rpd.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA8Unorm;
                id<MTLRenderPipelineState> rps = [g_dev newRenderPipelineStateWithDescriptor:rpd error:&err];
                if (!rps) {
                    reply_err(SLIME_GPU_ERR_SHADER, err ? err.localizedDescription.UTF8String : "render PSO failed");
                    continue;
                }
                MTLTextureDescriptor *td = [MTLTextureDescriptor
                    texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:w height:h mipmapped:NO];
                td.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
                td.storageMode = MTLStorageModeShared;
                id<MTLTexture> target = [g_dev newTextureWithDescriptor:td];
                MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
                pass.colorAttachments[0].texture = target;
                pass.colorAttachments[0].loadAction = MTLLoadActionClear;
                pass.colorAttachments[0].storeAction = MTLStoreActionStore;
                pass.colorAttachments[0].clearColor = MTLClearColorMake(0.0, 0.0, 0.0, 1.0);
                id<MTLCommandBuffer> cb = [g_queues[0] commandBuffer];
                id<MTLRenderCommandEncoder> re = [cb renderCommandEncoderWithDescriptor:pass];
                [re setRenderPipelineState:rps];
                [re drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4];
                [re endEncoding];
                [cb commit];
                [cb waitUntilCompleted];
                if (cb.status == MTLCommandBufferStatusError) {
                    reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "Metal render pass error");
                    continue;
                }
                size_t total = (size_t)w * (size_t)h * 4;
                uint8_t *px = (uint8_t *)malloc(total);
                [target getBytes:px bytesPerRow:(size_t)w * 4 fromRegion:MTLRegionMake2D(0, 0, w, h) mipmapLevel:0];
                printf("OK %zu\n", total);
                fwrite(px, 1, total, stdout);
                fflush(stdout);
                free(px);
                continue;
            }

            reply_err(SLIME_GPU_ERR_UNSUPPORTED, "unknown runtime command");
        }
    }
    return 0;
}
