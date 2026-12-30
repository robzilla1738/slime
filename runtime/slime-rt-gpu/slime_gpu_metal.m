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
 *   - Writable 2D storage textures (`r32uint`, `r32sint`, `r32float`, `rgba8unorm`, `rgba32float`)
 *   - Offscreen render pass (`RENDER_QUAD`) reading back RGBA8 pixels
 *   - Explicit fault injection (`queue_fault`, `device_lost`) and `RECOVER`
 */

#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include "slime_gpu_rpc_common.h"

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
    uint32_t width, height;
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
    uint64_t fence_id;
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
static uint64_t g_next_fence = 1, g_epoch = 1;
static int g_device_lost = 0, g_inject_queue_fault = 0;

static BufSlot *find_buf(uint32_t id) { SLIME_GPU_FIND_ID(g_bufs, SLIME_GPU_MAX_BUFFERS, alive, id, id); }
static TexSlot *find_tex(uint32_t id) { SLIME_GPU_FIND_ID(g_texs, SLIME_GPU_MAX_TEXTURES, alive, id, id); }
static PipeSlot *find_pipe(uint32_t id) { SLIME_GPU_FIND_ID(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, id, id); }
static FenceSlot *find_fence(uint64_t f) { SLIME_GPU_FIND_ID(g_fences, SLIME_GPU_MAX_FENCES, active, fence_id, f); }

static uint64_t mtl_gpu_ns(id<MTLCommandBuffer> cb) {
    double dt = cb.GPUEndTime - cb.GPUStartTime;
    return dt > 0.0 ? (uint64_t)(dt * 1.0e9) : 0;
}

static void reset_resources(void) {
    for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) { g_bufs[i].alive = 0; g_bufs[i].buf = nil; }
    for (int i = 0; i < SLIME_GPU_MAX_TEXTURES; i++) { g_texs[i].alive = 0; g_texs[i].tex = nil; }
    for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) { g_pipes[i].alive = 0; g_pipes[i].pso = nil; }
    for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) {
        g_fences[i].active = 0; g_fences[i].cb = nil; g_fences[i].state = nil;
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
    const char *arch = [g_dev supportsFamily:MTLGPUFamilyApple9] ? "apple9"
                     : [g_dev supportsFamily:MTLGPUFamilyApple8] ? "apple8"
                     : [g_dev supportsFamily:MTLGPUFamilyApple7] ? "apple7"
                     : "metal";
    NSOperatingSystemVersion osver = [[NSProcessInfo processInfo] operatingSystemVersion];
    int has_simd = [g_dev supportsFamily:MTLGPUFamilyApple7];
    char features[256];
    snprintf(features, sizeof(features),
             "\"storage_atomics_u32\",\"storage_atomics_i32\",\"half_float\","
             "\"storage_textures\",\"indirect_dispatch\",\"async_readback\",\"timestamp_query\",\"multi_queue\"%s%s",
             has_simd ? ",\"subgroups\",\"subgroup_ballot\",\"subgroup_arithmetic\",\"subgroup_shuffle\"" : "",
             has_simd ? ",\"matrix_units\"" : "");
    SlimeGpuProbe p = {
        .backend = "metal",
        .device_name = g_dev.name ? g_dev.name.UTF8String : "Apple Metal Device",
        .vendor = "Apple",
        .vendor_id = 4203,
        .device_id = 0,
        .architecture = arch,
        .driver_version = osver.majorVersion >= 26 ? "Metal 4" : "Metal 3",
        .device_class = g_dev.hasUnifiedMemory ? "INTEGRATED_GPU" : "DISCRETE_GPU",
        .epoch = g_epoch,
        .max_buffer_bytes = (uint64_t)g_dev.maxBufferLength,
        .max_workgroup_storage_bytes = (uint64_t)g_dev.maxThreadgroupMemoryLength,
        .max_workgroup_x = (uint64_t)g_dev.maxThreadsPerThreadgroup.width,
        .max_workgroup_y = (uint64_t)g_dev.maxThreadsPerThreadgroup.height,
        .max_workgroup_z = (uint64_t)g_dev.maxThreadsPerThreadgroup.depth,
        .max_queues = SLIME_GPU_MAX_QUEUES,
        .subgroup_size = has_simd ? 32 : 0,
        .features_json = features,
    };
    slime_gpu_print_probe_json(&p);
}

static size_t tex_bpp(const char *fmt) { return strcmp(fmt, "rgba32float") == 0 ? 16 : 4; }

static MTLPixelFormat parse_pixel_format(const char *fmt) {
    if (strcmp(fmt, "r32uint") == 0) return MTLPixelFormatR32Uint;
    if (strcmp(fmt, "r32sint") == 0) return MTLPixelFormatR32Sint;
    if (strcmp(fmt, "r32float") == 0) return MTLPixelFormatR32Float;
    if (strcmp(fmt, "rgba8unorm") == 0) return MTLPixelFormatRGBA8Unorm;
    if (strcmp(fmt, "rgba32float") == 0) return MTLPixelFormatRGBA32Float;
    return MTLPixelFormatInvalid;
}

static void handle_dispatch(const char *args) {
    if (g_inject_queue_fault) {
        g_inject_queue_fault = 0;
        slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected Metal queue fault");
        return;
    }
    SlimeGpuDispatch d;
    if (!slime_gpu_parse_dispatch(args, SLIME_GPU_MAX_QUEUES, 30, 32, &d)) return;
    PipeSlot *ps = find_pipe(d.pipe_id);
    if (!ps) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "unknown pipeline id"); return; }

    id<MTLCommandBuffer> cb = [g_queues[d.qidx] commandBuffer];
    if (!cb) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "commandBuffer returned nil"); return; }

    for (uint32_t i = 0; i < d.nwaits; i++) {
        FenceSlot *fs = find_fence(d.wait_fences[i]);
        if (fs && fs->state && !__atomic_load_n(&fs->state->completed, __ATOMIC_ACQUIRE)) {
            [cb encodeWaitForEvent:g_events[fs->qidx] value:d.wait_fences[i]];
        }
    }

    id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder];
    [enc setComputePipelineState:ps->pso];

    uint32_t sizes[SLIME_GPU_MAX_DISPATCH_BUFS] = {0};
    for (uint32_t i = 0; i < d.nbufs; i++) {
        BufSlot *bs = find_buf(d.buf_ids[i]);
        if (!bs || d.buf_offs[i] > bs->bytes) {
            [enc endEncoding];
            slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid buffer binding");
            return;
        }
        [enc setBuffer:bs->buf offset:(NSUInteger)d.buf_offs[i] atIndex:i];
        sizes[i] = (uint32_t)(bs->bytes - d.buf_offs[i]);
    }
    // Populate Naga's runtime-array sizes buffer at slot 30.
    [enc setBytes:sizes length:sizeof(sizes) atIndex:30];

    for (uint32_t i = 0; i < ps->tg_count; i++) {
        [enc setThreadgroupMemoryLength:ps->tg_sizes[i] atIndex:ps->tg_indices[i]];
    }
    for (uint32_t i = 0; i < d.ntexs; i++) {
        TexSlot *ts = find_tex(d.tex_ids[i]);
        if (!ts) {
            [enc endEncoding];
            slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid texture binding");
            return;
        }
        [enc setTexture:ts->tex atIndex:i];
    }

    MTLSize tpg = MTLSizeMake(ps->tx, ps->ty, ps->tz);
    if (d.indirect) {
        BufSlot *ab = find_buf((uint32_t)d.g0);
        if (!ab || d.g1 + 12 > ab->bytes) {
            [enc endEncoding];
            slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid indirect args buffer");
            return;
        }
        [enc dispatchThreadgroupsWithIndirectBuffer:ab->buf indirectBufferOffset:(NSUInteger)d.g1 threadsPerThreadgroup:tpg];
    } else {
        [enc dispatchThreadgroups:MTLSizeMake((NSUInteger)d.g0, (NSUInteger)d.g1, (NSUInteger)d.g2) threadsPerThreadgroup:tpg];
    }
    [enc endEncoding];

    int fslot;
    SLIME_GPU_FIND_FREE(g_fences, SLIME_GPU_MAX_FENCES, active, fslot);
    if (fslot < 0) {
        for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) {
            if (g_fences[i].state && __atomic_load_n(&g_fences[i].state->completed, __ATOMIC_ACQUIRE)) {
                fslot = i; g_fences[i].cb = nil; g_fences[i].state = nil; break;
            }
        }
    }
    if (fslot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "fence table full"); return; }

    uint64_t fence = g_next_fence++;
    SlimeFenceState *st = [[SlimeFenceState alloc] init];
    g_fences[fslot] = (FenceSlot){1, d.qidx, fence, st, cb};
    [cb encodeSignalEvent:g_events[d.qidx] value:fence];
    if (d.async_mode) {
        // Capture heap-allocated `st` so slot reuse or RECOVER can never race the callback.
        [cb addCompletedHandler:^(id<MTLCommandBuffer> done) {
            if (done.status == MTLCommandBufferStatusError) {
                const char *msg = done.error ? done.error.localizedDescription.UTF8String : "Metal execution error";
                strncpy(st->error, msg, sizeof(st->error) - 1);
                __atomic_store_n(&st->faulted, 1, __ATOMIC_RELEASE);
            }
            uint64_t ns = mtl_gpu_ns(done);
            if (ns) st->gpu_ns = ns;
            __atomic_store_n(&st->completed, 1, __ATOMIC_RELEASE);
        }];
        [cb commit];
        printf("OK {\"fence\":%" PRIu64 "}\n", fence);
    } else {
        [cb commit];
        [cb waitUntilCompleted];
        if (cb.status == MTLCommandBufferStatusError) {
            const char *emsg = cb.error ? cb.error.localizedDescription.UTF8String : "Metal queue error";
            g_fences[fslot].active = 0; g_fences[fslot].cb = nil; g_fences[fslot].state = nil;
            slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, emsg);
            return;
        }
        st->gpu_ns = mtl_gpu_ns(cb);
        __atomic_store_n(&st->completed, 1, __ATOMIC_RELEASE);
        g_fences[fslot].cb = nil;
        printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", fence, st->gpu_ns);
    }
    fflush(stdout);
}

static void handle_compile(const char *line) {
    uint32_t pid = 0, tx = 1, ty = 1, tz = 1, elen = 0, slen = 0;
    if (sscanf(line, "%*s %u %u %u %u %u %u", &pid, &tx, &ty, &tz, &elen, &slen) != 6) {
        slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad COMPILE syntax"); return;
    }
    char *entry = slime_gpu_read_cstr(elen);
    char *src = slime_gpu_read_cstr(slen);
    if (!entry || !src) {
        free(entry); free(src); slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "short payload in COMPILE"); return;
    }
    NSString *ns_src = [[NSString alloc] initWithBytes:src length:slen encoding:NSUTF8StringEncoding];
    NSString *ns_entry = [[NSString alloc] initWithBytes:entry length:elen encoding:NSUTF8StringEncoding];
    free(src);
    NSError *err = nil;
    id<MTLLibrary> lib = [g_dev newLibraryWithSource:ns_src options:nil error:&err];
    if (!lib) {
        free(entry);
        slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, err ? err.localizedDescription.UTF8String : "MSL compile failed");
        return;
    }
    id<MTLFunction> fn = [lib newFunctionWithName:ns_entry];
    if (!fn) { free(entry); slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "MSL entry function not found"); return; }
    MTLComputePipelineReflection *refl = nil;
    id<MTLComputePipelineState> pso = [g_dev newComputePipelineStateWithFunction:fn options:MTLPipelineOptionBindingInfo reflection:&refl error:&err];
    if (!pso) {
        free(entry);
        slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, err ? err.localizedDescription.UTF8String : "PSO creation failed");
        return;
    }
    int slot;
    SLIME_GPU_FIND_FREE(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, slot);
    if (slot < 0) { free(entry); slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "pipeline table full"); return; }
    g_pipes[slot] = (PipeSlot){ .alive = 1, .id = pid, .tx = tx, .ty = ty, .tz = tz, .pso = pso };
    if (refl) {
        for (id<MTLBinding> b in refl.bindings) {
            if (b.type != MTLBindingTypeThreadgroupMemory || g_pipes[slot].tg_count >= 16) continue;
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
    strncpy(g_pipes[slot].entry, entry, sizeof(g_pipes[slot].entry) - 1);
    free(entry);
    printf("OK {\"pipeline_id\":%u,\"max_threads\":%lu}\n", pid, (unsigned long)pso.maxTotalThreadsPerThreadgroup);
    fflush(stdout);
}

static void handle_render_quad(const char *line) {
    uint32_t w = 0, h = 0, vlen = 0, flen = 0, slen = 0;
    if (sscanf(line, "%*s %u %u %u %u %u", &w, &h, &vlen, &flen, &slen) != 5 || w == 0 || h == 0) {
        slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad RENDER_QUAD syntax"); return;
    }
    char *vs = slime_gpu_read_cstr(vlen);
    char *fs = slime_gpu_read_cstr(flen);
    char *src = slime_gpu_read_cstr(slen);
    if (!vs || !fs || !src) {
        free(vs); free(fs); free(src); slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "short payload in RENDER_QUAD"); return;
    }
    NSError *err = nil;
    id<MTLLibrary> lib = [g_dev newLibraryWithSource:[[NSString alloc] initWithBytes:src length:slen encoding:NSUTF8StringEncoding] options:nil error:&err];
    free(src);
    if (!lib) {
        free(vs); free(fs);
        slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, err ? err.localizedDescription.UTF8String : "MSL render compile failed");
        return;
    }
    id<MTLFunction> vfn = [lib newFunctionWithName:[[NSString alloc] initWithBytes:vs length:vlen encoding:NSUTF8StringEncoding]];
    id<MTLFunction> ffn = [lib newFunctionWithName:[[NSString alloc] initWithBytes:fs length:flen encoding:NSUTF8StringEncoding]];
    free(vs); free(fs);
    if (!vfn || !ffn) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "render entry point not found"); return; }

    MTLRenderPipelineDescriptor *rpd = [[MTLRenderPipelineDescriptor alloc] init];
    rpd.vertexFunction = vfn;
    rpd.fragmentFunction = ffn;
    rpd.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA8Unorm;
    id<MTLRenderPipelineState> rps = [g_dev newRenderPipelineStateWithDescriptor:rpd error:&err];
    if (!rps) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, err ? err.localizedDescription.UTF8String : "render PSO failed"); return; }

    MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:w height:h mipmapped:NO];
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
    if (cb.status == MTLCommandBufferStatusError) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "Metal render pass error"); return; }

    size_t total = (size_t)w * (size_t)h * 4;
    uint8_t *px = (uint8_t *)malloc(total);
    if (!px) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "host readback malloc failed"); return; }
    [target getBytes:px bytesPerRow:(size_t)w * 4 fromRegion:MTLRegionMake2D(0, 0, w, h) mipmapLevel:0];
    printf("OK %zu\n", total);
    fwrite(px, 1, total, stdout);
    fflush(stdout);
    free(px);
}

int main(void) {
    @autoreleasepool {
        g_dev = MTLCreateSystemDefaultDevice();
        if (!g_dev) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no Apple Metal device available"); return 2; }
        if (!init_queues()) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "failed creating Metal command queues"); return 3; }

        char line[SLIME_GPU_CMD_LINE_CAP], cmd[64];
        int rc;
        while ((rc = slime_gpu_read_cmd(line, sizeof(line), cmd)) != 0) {
            if (rc < 0) continue;
            if (strcmp(cmd, "QUIT") == 0) { reset_resources(); puts("OK bye"); fflush(stdout); return 0; }
            if (strcmp(cmd, "PROBE") == 0) { handle_probe(); continue; }
            if (strcmp(cmd, "FAULT") == 0) { slime_gpu_handle_fault(line, &g_inject_queue_fault, &g_device_lost); continue; }
            if (strcmp(cmd, "RECOVER") == 0) {
                reset_resources(); g_device_lost = 0; g_inject_queue_fault = 0; g_epoch++;
                if (!init_queues()) {
                    g_device_lost = 1;
                    slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "failed recreating Metal command queues during RECOVER");
                    continue;
                }
                printf("OK {\"epoch\":%" PRIu64 "}\n", g_epoch); fflush(stdout);
                continue;
            }
            if (g_device_lost) {
                slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); continue;
            }
            if (strcmp(cmd, "ALLOC") == 0) {
                uint32_t rid = 0, usage = 0; uint64_t bytes = 0;
                if (sscanf(line, "%*s %u %" SCNu64 " %u", &rid, &bytes, &usage) != 3) {
                    slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad ALLOC syntax"); continue;
                }
                if (bytes == 0) bytes = 4;
                if (bytes > (uint64_t)g_dev.maxBufferLength) {
                    slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "buffer exceeds MTLDevice.maxBufferLength"); continue;
                }
                int slot;
                SLIME_GPU_FIND_FREE(g_bufs, SLIME_GPU_MAX_BUFFERS, alive, slot);
                if (slot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "buffer slot table full"); continue; }
                id<MTLBuffer> buf = [g_dev newBufferWithLength:(NSUInteger)bytes options:MTLResourceStorageModeShared];
                if (!buf) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "newBufferWithLength returned nil"); continue; }
                memset(buf.contents, 0, (size_t)bytes);
                g_bufs[slot] = (BufSlot){1, rid, bytes, usage, buf};
                printf("OK {\"allocated\":%" PRIu64 "}\n", bytes); fflush(stdout);
                continue;
            }
            if (strcmp(cmd, "FREE") == 0) {
                uint32_t id = 0; sscanf(line, "%*s %u", &id);
                BufSlot *b = find_buf(id);
                if (!b) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); continue; }
                b->alive = 0; b->buf = nil; // ARC defers dealloc while any MTLCommandBuffer retains it.
                puts("OK freed"); fflush(stdout);
                continue;
            }
            if (strcmp(cmd, "WRITE") == 0 || strcmp(cmd, "READ") == 0) {
                int is_write = (cmd[0] == 'W');
                uint32_t id = 0; uint64_t off = 0, len = 0;
                if (sscanf(line, "%*s %u %" SCNu64 " %" SCNu64, &id, &off, &len) != 3) {
                    slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, is_write ? "bad WRITE syntax" : "bad READ syntax"); continue;
                }
                uint8_t *tmp = is_write ? slime_gpu_read_bytes((size_t)len) : NULL;
                if (is_write && len > 0 && !tmp) {
                    slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "short stdin payload in WRITE"); continue;
                }
                BufSlot *b = find_buf(id);
                if (!b) { free(tmp); slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); continue; }
                if (off > b->bytes || len > b->bytes - off) {
                    free(tmp);
                    slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, is_write ? "WRITE range out of bounds" : "READ range out of bounds");
                    continue;
                }
                if (is_write) {
                    if (len > 0) memcpy((uint8_t *)b->buf.contents + off, tmp, (size_t)len);
                    free(tmp); puts("OK written");
                } else {
                    printf("OK %" PRIu64 "\n", len);
                    if (len > 0) fwrite((const uint8_t *)b->buf.contents + off, 1, (size_t)len, stdout);
                }
                fflush(stdout);
                continue;
            }
            if (strcmp(cmd, "CREATE_TEX") == 0) {
                uint32_t rid = 0, w = 0, h = 0; char fmt[32] = {0};
                if (sscanf(line, "%*s %u %u %u %31s", &rid, &w, &h, fmt) != 4) {
                    slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad CREATE_TEX syntax"); continue;
                }
                MTLPixelFormat pfmt = parse_pixel_format(fmt);
                if (pfmt == MTLPixelFormatInvalid || w == 0 || h == 0) {
                    slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "unsupported texture format or zero size"); continue;
                }
                int slot;
                SLIME_GPU_FIND_FREE(g_texs, SLIME_GPU_MAX_TEXTURES, alive, slot);
                if (slot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "texture table full"); continue; }
                MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:pfmt width:w height:h mipmapped:NO];
                td.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
                td.storageMode = MTLStorageModeShared;
                id<MTLTexture> tex = [g_dev newTextureWithDescriptor:td];
                if (!tex) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "newTextureWithDescriptor returned nil"); continue; }
                g_texs[slot] = (TexSlot){ .alive = 1, .id = rid, .width = w, .height = h, .tex = tex };
                strncpy(g_texs[slot].format, fmt, sizeof(g_texs[slot].format) - 1);
                puts("OK texture_created"); fflush(stdout);
                continue;
            }
            if (strcmp(cmd, "READ_TEX") == 0) {
                uint32_t id = 0; sscanf(line, "%*s %u", &id);
                TexSlot *t = find_tex(id);
                if (!t) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown texture id"); continue; }
                size_t row = (size_t)t->width * tex_bpp(t->format);
                size_t total = row * (size_t)t->height;
                uint8_t *buf = (uint8_t *)malloc(total);
                if (!buf) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "host readback malloc failed"); continue; }
                [t->tex getBytes:buf bytesPerRow:row fromRegion:MTLRegionMake2D(0, 0, t->width, t->height) mipmapLevel:0];
                printf("OK %zu\n", total);
                fwrite(buf, 1, total, stdout); fflush(stdout); free(buf);
                continue;
            }
            if (strcmp(cmd, "COMPILE") == 0) { handle_compile(line); continue; }
            if (strcmp(cmd, "DISPATCH") == 0) { handle_dispatch(line + strlen(cmd)); continue; }
            if (strcmp(cmd, "POLL") == 0 || strcmp(cmd, "WAIT") == 0) {
                uint64_t f = 0; sscanf(line, "%*s %" SCNu64, &f);
                FenceSlot *fs = find_fence(f);
                if (!fs || !fs->state) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); continue; }
                if (cmd[0] == 'P') {
                    if (!__atomic_load_n(&fs->state->completed, __ATOMIC_ACQUIRE)) puts("OK {\"done\":false}");
                    else if (__atomic_load_n(&fs->state->faulted, __ATOMIC_ACQUIRE)) {
                        slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, fs->state->error[0] ? fs->state->error : "Metal fault"); continue;
                    } else printf("OK {\"done\":true,\"gpu_ns\":%" PRIu64 "}\n", fs->state->gpu_ns);
                } else {
                    id<MTLCommandBuffer> cb = fs->cb;
                    if (cb) [cb waitUntilCompleted];
                    if ((cb && cb.status == MTLCommandBufferStatusError) ||
                        __atomic_load_n(&fs->state->faulted, __ATOMIC_ACQUIRE)) {
                        const char *emsg = fs->state->error[0] ? fs->state->error
                            : (cb && cb.error ? cb.error.localizedDescription.UTF8String : "Metal fault");
                        fs->cb = nil;
                        slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, emsg); continue;
                    }
                    if (cb) {
                        uint64_t ns = mtl_gpu_ns(cb);
                        if (ns) fs->state->gpu_ns = ns;
                        fs->cb = nil;
                    }
                    __atomic_store_n(&fs->state->completed, 1, __ATOMIC_RELEASE);
                    printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", f, fs->state->gpu_ns);
                }
                fflush(stdout);
                continue;
            }
            if (strcmp(cmd, "RENDER_QUAD") == 0) { handle_render_quad(line); continue; }
            slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "unknown runtime command");
        }
    }
    return 0;
}
