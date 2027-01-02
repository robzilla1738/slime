/* Direct Apple Metal native runtime for Slime (`slime-gpu` G06 / G08 / T05 / W03).
 * Supports stdio RPC and optional in-process zero-RPC shared library (`-DSLIME_GPU_LIB`). */
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include "slime_gpu_rpc_common.h"
#include "slime_metal_readback.h"

typedef struct { int alive; uint32_t id, usage; uint64_t bytes; id<MTLBuffer> buf; } BufSlot;
typedef struct { int alive; uint32_t id; id<MTLTexture> tex; } TexSlot;
typedef struct { int alive; uint32_t id, tx, ty, tz, tg_count, tg_indices[16]; NSUInteger tg_sizes[16]; id<MTLComputePipelineState> pso; } PipeSlot;
typedef struct { int active; uint32_t qidx; uint64_t fence_id, gpu_ns; id<MTLCommandBuffer> cb; } FenceSlot;

static BufSlot g_bufs[SLIME_GPU_MAX_BUFFERS]; static TexSlot g_texs[SLIME_GPU_MAX_TEXTURES];
static PipeSlot g_pipes[SLIME_GPU_MAX_PIPELINES]; static FenceSlot g_fences[SLIME_GPU_MAX_FENCES];
static id<MTLDevice> g_dev = nil; static id<MTLCommandQueue> g_queues[SLIME_GPU_MAX_QUEUES]; static id<MTLEvent> g_events[SLIME_GPU_MAX_QUEUES];
static uint64_t g_next_fence = 1, g_epoch = 1; static int g_device_lost = 0, g_inject_queue_fault = 0, g_math_mode = 0;

static BufSlot *find_buf(uint32_t id) { SLIME_GPU_FIND_ID(g_bufs, SLIME_GPU_MAX_BUFFERS, alive, id, id); }
static TexSlot *find_tex(uint32_t id) { SLIME_GPU_FIND_ID(g_texs, SLIME_GPU_MAX_TEXTURES, alive, id, id); }
static PipeSlot *find_pipe(uint32_t id) { SLIME_GPU_FIND_ID(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, id, id); }
static FenceSlot *find_fence(uint64_t f) { SLIME_GPU_FIND_ID(g_fences, SLIME_GPU_MAX_FENCES, active, fence_id, f); }

static MTLCompileOptions *compile_opts(int mode) {
    if (mode == 0) return nil;
    MTLCompileOptions *opts = [[MTLCompileOptions alloc] init];
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    opts.fastMathEnabled = (mode == 2);
#pragma clang diagnostic pop
    if (@available(macOS 15.0, *)) {
        opts.mathMode = (mode == 1) ? MTLMathModeSafe : MTLMathModeFast;
        opts.mathFloatingPointFunctions = (mode == 1) ? MTLMathFloatingPointFunctionsPrecise : MTLMathFloatingPointFunctionsFast;
    }
    return opts;
}
static bool fence_pending(const FenceSlot *fs) {
    if (!fs->cb) return false;
    MTLCommandBufferStatus st = fs->cb.status; return st != MTLCommandBufferStatusCompleted && st != MTLCommandBufferStatusError;
}
static bool reply_fence(FenceSlot *fs, bool poll, int *out_done, uint64_t *out_ns) {
    if (poll && fence_pending(fs)) {
        if (g_rt_inproc) { if (out_done) *out_done = 0; if (out_ns) *out_ns = 0; return true; }
        puts("OK {\"done\":false}"); fflush(stdout); return true;
    }
    id<MTLCommandBuffer> cb = fs->cb;
    if (cb) {
        if (!poll) [cb waitUntilCompleted];
        if (cb.status == MTLCommandBufferStatusError) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, cb.error.localizedDescription.UTF8String ?: "Metal fault"); return false; }
        double dt = cb.GPUEndTime - cb.GPUStartTime; fs->gpu_ns = dt > 0.0 ? (uint64_t)(dt * 1.0e9) : 0; fs->cb = nil;
    }
    if (g_rt_inproc) { if (out_done) *out_done = 1; if (out_ns) *out_ns = fs->gpu_ns; return true; }
    if (poll) printf("OK {\"done\":true,\"gpu_ns\":%" PRIu64 "}\n", fs->gpu_ns);
    else printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", fs->fence_id, fs->gpu_ns);
    fflush(stdout); return true;
}
static void reset_resources(void) {
    for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) { g_bufs[i].alive = 0; g_bufs[i].buf = nil; }
    for (int i = 0; i < SLIME_GPU_MAX_TEXTURES; i++) { g_texs[i].alive = 0; g_texs[i].tex = nil; }
    for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) { g_pipes[i].alive = 0; g_pipes[i].pso = nil; }
    for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) g_fences[i] = (FenceSlot){0};
}
static int init_queues(void) {
    for (int i = 0; i < SLIME_GPU_MAX_QUEUES; i++) { g_queues[i] = [g_dev newCommandQueue]; g_events[i] = [g_dev newEvent]; if (!g_queues[i] || !g_events[i]) return 0; }
    return 1;
}
static void commit_fenced(id<MTLCommandBuffer> cb, uint32_t qidx, int async_mode, uint64_t *out_fence, uint64_t *out_ns) {
    int fslot; SLIME_GPU_FIND_FREE(g_fences, SLIME_GPU_MAX_FENCES, active, fslot);
    if (fslot < 0) for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) if (!fence_pending(&g_fences[i])) { fslot = i; break; }
    if (fslot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "fence table full"); return; }
    uint64_t fence = g_next_fence++; FenceSlot *fs = &g_fences[fslot];
    *fs = (FenceSlot){ .active = 1, .qidx = qidx, .fence_id = fence, .cb = cb };
    [cb encodeSignalEvent:g_events[qidx] value:fence]; [cb commit]; if (out_fence) *out_fence = fence;
    if (async_mode) { if (!g_rt_inproc) { printf("OK {\"fence\":%" PRIu64 "}\n", fence); fflush(stdout); } if (out_ns) *out_ns = 0; }
    else if (!reply_fence(fs, false, NULL, out_ns)) *fs = (FenceSlot){0};
}
static uint32_t pipeline_width(NSString *kernel) {
    id<MTLLibrary> lib = [g_dev newLibraryWithSource:[@"#include <metal_stdlib>\nusing namespace metal;\n" stringByAppendingString:kernel] options:compile_opts(g_math_mode) error:NULL];
    id<MTLFunction> fn = [lib newFunctionWithName:@"probe"];
    return fn ? (uint32_t)[g_dev newComputePipelineStateWithFunction:fn error:NULL].threadExecutionWidth : 0;
}
static void handle_probe(void) {
    const char *arch = [g_dev supportsFamily:MTLGPUFamilyApple9] ? "apple9" : [g_dev supportsFamily:MTLGPUFamilyApple8] ? "apple8" : [g_dev supportsFamily:MTLGPUFamilyApple7] ? "apple7" : "metal";
    NSOperatingSystemVersion osver = [[NSProcessInfo processInfo] operatingSystemVersion]; bool apple7 = [g_dev supportsFamily:MTLGPUFamilyApple7];
    uint32_t width = apple7 ? 32 : pipeline_width(@"kernel void probe(device uint *p [[buffer(0)]], uint i [[thread_position_in_grid]]) { uint x = p[i]; uint mask = uint(uint64_t(simd_ballot(x != 0))); p[i] = simd_prefix_inclusive_sum(x) + simd_sum(x) + simd_shuffle_xor(x, 1) + mask; }");
    bool matrix = apple7 || pipeline_width(@"kernel void probe(device float *p [[buffer(0)]]) { simdgroup_float8x8 a, b, c, d; simdgroup_load(a, p, 8); simdgroup_load(b, p+64, 8); simdgroup_load(c, p+128, 8); simdgroup_multiply_accumulate(d, a, b, c); simdgroup_store(d, p+192, 8); }") != 0;
    char features[256];
    snprintf(features, sizeof(features), "\"storage_atomics_u32\",\"storage_atomics_i32\",\"half_float\",\"storage_textures\",\"indirect_dispatch\",\"async_readback\",\"timestamp_query\",\"multi_queue\"%s%s",
             width ? ",\"subgroups\",\"subgroup_ballot\",\"subgroup_arithmetic\",\"subgroup_shuffle\"" : "", matrix ? ",\"matrix_units\"" : "");
    SlimeGpuProbe p = { .backend = "metal", .device_name = g_dev.name ? g_dev.name.UTF8String : "Apple Metal Device", .vendor = "Apple", .vendor_id = 4203, .device_id = 0,
        .architecture = arch, .driver_version = osver.majorVersion >= 26 ? "Metal 4" : "Metal 3", .device_class = g_dev.hasUnifiedMemory ? "INTEGRATED_GPU" : "DISCRETE_GPU",
        .epoch = g_epoch, .max_buffer_bytes = (uint64_t)g_dev.maxBufferLength, .max_workgroup_storage_bytes = (uint64_t)g_dev.maxThreadgroupMemoryLength,
        .max_workgroup_x = (uint64_t)g_dev.maxThreadsPerThreadgroup.width, .max_workgroup_y = (uint64_t)g_dev.maxThreadsPerThreadgroup.height,
        .max_workgroup_z = (uint64_t)g_dev.maxThreadsPerThreadgroup.depth, .max_queues = SLIME_GPU_MAX_QUEUES, .subgroup_size = width, .features_json = features };
    slime_gpu_print_probe_json(&p);
}
static void do_math_mode(const char *m) {
    int mode = 0; if (!slime_gpu_parse_math_mode(m, &mode)) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "MATH_MODE must be default, strict, safe, or fast"); return; }
    g_math_mode = mode == 3 ? 2 : mode == 0 ? 0 : 1; if (!g_rt_inproc) { printf("OK {\"math_mode\":\"%s\"}\n", m); fflush(stdout); }
}
static void do_recover(uint64_t *out_epoch) {
    reset_resources(); g_device_lost = 0; g_inject_queue_fault = 0; g_epoch++;
    if (!init_queues()) { g_device_lost = 1; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "failed recreating Metal command queues during RECOVER"); return; }
    if (out_epoch) *out_epoch = g_epoch; if (!g_rt_inproc) { printf("OK {\"epoch\":%" PRIu64 "}\n", g_epoch); fflush(stdout); }
}
static void do_alloc(uint32_t rid, uint64_t bytes, uint32_t usage) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); return; }
    if (bytes == 0) bytes = 4; if (bytes > (uint64_t)g_dev.maxBufferLength) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "buffer exceeds MTLDevice.maxBufferLength"); return; }
    int slot; SLIME_GPU_FIND_FREE(g_bufs, SLIME_GPU_MAX_BUFFERS, alive, slot); if (slot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "buffer slot table full"); return; }
    id<MTLBuffer> buf = [g_dev newBufferWithLength:(NSUInteger)bytes options:MTLResourceStorageModeShared];
    if (!buf) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "newBufferWithLength returned nil"); return; }
    memset(buf.contents, 0, (size_t)bytes); g_bufs[slot] = (BufSlot){1, rid, usage, bytes, buf}; if (!g_rt_inproc) { printf("OK {\"allocated\":%" PRIu64 "}\n", bytes); fflush(stdout); }
}
static void do_free(uint32_t id) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); return; }
    BufSlot *b = find_buf(id); if (!b) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); return; }
    b->alive = 0; b->buf = nil; if (!g_rt_inproc) { puts("OK freed"); fflush(stdout); }
}
static void do_copy(uint32_t qidx, int async_mode, uint32_t dst_id, uint64_t dst_off, uint32_t src_id, uint64_t src_off, uint64_t len, const uint64_t *waits, uint32_t nwaits, uint64_t *out_fence, uint64_t *out_ns) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); return; }
    if (g_inject_queue_fault) { g_inject_queue_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected Metal queue fault"); return; }
    if (qidx >= SLIME_GPU_MAX_QUEUES || nwaits > SLIME_GPU_MAX_DISPATCH_WAITS) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "invalid COPY queue or wait count"); return; }
    BufSlot *src = find_buf(src_id), *dst = find_buf(dst_id); if (!src || !dst) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown COPY buffer id"); return; }
    if (src_off > src->bytes || len > src->bytes - src_off || dst_off > dst->bytes || len > dst->bytes - dst_off) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "COPY range out of bounds"); return; }
    if (src_id == dst_id && len > 0 && src_off < dst_off + len && dst_off < src_off + len) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "overlapping in-place COPY is unsupported"); return; }
    id<MTLCommandBuffer> cb = [g_queues[qidx] commandBuffer]; if (!cb) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "commandBuffer returned nil"); return; }
    for (uint32_t i = 0; i < nwaits; i++) { FenceSlot *fs = find_fence(waits[i]); if (fs && fence_pending(fs)) [cb encodeWaitForEvent:g_events[fs->qidx] value:waits[i]]; }
    if (len > 0) { id<MTLBlitCommandEncoder> blit = [cb blitCommandEncoder]; if (!blit) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "blitCommandEncoder returned nil"); return; } [blit copyFromBuffer:src->buf sourceOffset:(NSUInteger)src_off toBuffer:dst->buf destinationOffset:(NSUInteger)dst_off size:(NSUInteger)len]; [blit endEncoding]; }
    commit_fenced(cb, qidx, async_mode, out_fence, out_ns);
}
static void do_dispatch(const SlimeGpuDispatch *d, uint64_t *out_fence, uint64_t *out_ns) {
    PipeSlot *ps = find_pipe(d->pipe_id); if (!ps) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "unknown pipeline id"); return; }
    id<MTLCommandBuffer> cb = [g_queues[d->qidx] commandBuffer]; if (!cb) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "commandBuffer returned nil"); return; }
    for (uint32_t i = 0; i < d->nwaits; i++) { FenceSlot *fs = find_fence(d->wait_fences[i]); if (fs && fence_pending(fs)) [cb encodeWaitForEvent:g_events[fs->qidx] value:d->wait_fences[i]]; }
    id<MTLComputeCommandEncoder> enc = [cb computeCommandEncoder]; [enc setComputePipelineState:ps->pso]; uint32_t sizes[SLIME_GPU_MAX_DISPATCH_BUFS] = {0};
    for (uint32_t i = 0; i < d->nbufs; i++) {
        BufSlot *bs = find_buf(d->buf_ids[i]); if (!bs || d->buf_offs[i] > bs->bytes) { [enc endEncoding]; slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid buffer binding"); return; }
        [enc setBuffer:bs->buf offset:(NSUInteger)d->buf_offs[i] atIndex:i]; sizes[i] = (uint32_t)(bs->bytes - d->buf_offs[i]);
    }
    [enc setBytes:sizes length:sizeof(sizes) atIndex:30];
    for (uint32_t i = 0; i < ps->tg_count; i++) [enc setThreadgroupMemoryLength:ps->tg_sizes[i] atIndex:ps->tg_indices[i]];
    for (uint32_t i = 0; i < d->ntexs; i++) {
        TexSlot *ts = find_tex(d->tex_ids[i]); if (!ts) { [enc endEncoding]; slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid texture binding"); return; }
        [enc setTexture:ts->tex atIndex:i];
    }
    MTLSize tpg = MTLSizeMake(ps->tx, ps->ty, ps->tz);
    if (d->indirect) {
        BufSlot *ab = find_buf((uint32_t)d->g0); if (!ab || d->g1 > ab->bytes || ab->bytes - d->g1 < 12) { [enc endEncoding]; slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid indirect args buffer"); return; }
        [enc dispatchThreadgroupsWithIndirectBuffer:ab->buf indirectBufferOffset:(NSUInteger)d->g1 threadsPerThreadgroup:tpg];
    } else [enc dispatchThreadgroups:MTLSizeMake((NSUInteger)d->g0, (NSUInteger)d->g1, (NSUInteger)d->g2) threadsPerThreadgroup:tpg];
    [enc endEncoding]; commit_fenced(cb, d->qidx, d->async_mode, out_fence, out_ns);
}
static void do_compile(uint32_t pid, uint32_t tx, uint32_t ty, uint32_t tz, NSString *entry, NSString *source) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); return; }
    if (!entry || !source) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "short or invalid UTF-8 shader payload"); return; }
    NSError *err = nil; MTLComputePipelineReflection *refl = nil;
    id<MTLLibrary> lib = [g_dev newLibraryWithSource:source options:compile_opts(g_math_mode) error:&err];
    if (!lib) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, err.localizedDescription.UTF8String ?: "MSL compile failed"); return; }
    id<MTLFunction> fn = [lib newFunctionWithName:entry]; if (!fn) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "MSL entry function not found"); return; }
    id<MTLComputePipelineState> pso = [g_dev newComputePipelineStateWithFunction:fn options:MTLPipelineOptionBindingInfo reflection:&refl error:&err];
    if (!pso) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, err ? err.localizedDescription.UTF8String : "PSO creation failed"); return; }
    int slot; SLIME_GPU_FIND_FREE(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, slot); if (slot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "pipeline table full"); return; }
    g_pipes[slot] = (PipeSlot){ .alive = 1, .id = pid, .tx = tx, .ty = ty, .tz = tz, .pso = pso };
    for (id<MTLBinding> b in refl.bindings) {
        if (b.type != MTLBindingTypeThreadgroupMemory || g_pipes[slot].tg_count >= 16) continue;
        id<MTLThreadgroupBinding> tb = (id<MTLThreadgroupBinding>)b;
        NSUInteger align = tb.threadgroupMemoryAlignment > 0 ? tb.threadgroupMemoryAlignment : 16, sz = tb.threadgroupMemoryDataSize > 0 ? tb.threadgroupMemoryDataSize : 16;
        sz = ((sz + align - 1) / align) * align; if (sz < 16) sz = 16;
        uint32_t idx = g_pipes[slot].tg_count++; g_pipes[slot].tg_indices[idx] = (uint32_t)tb.index; g_pipes[slot].tg_sizes[idx] = sz;
    }
    if (!g_rt_inproc) { printf("OK {\"pipeline_id\":%u,\"max_threads\":%lu}\n", pid, (unsigned long)pso.maxTotalThreadsPerThreadgroup); fflush(stdout); }
}
static MTLPixelFormat parse_pixel_format(const char *fmt) {
    static const MTLPixelFormat map[5] = { MTLPixelFormatR32Uint, MTLPixelFormatR32Sint, MTLPixelFormatR32Float, MTLPixelFormatRGBA8Unorm, MTLPixelFormatRGBA32Float };
    int c = slime_gpu_parse_tex_fmt_code(fmt, NULL); return c >= 0 ? map[c] : MTLPixelFormatInvalid;
}
static void emit_texture_result(id<MTLCommandBuffer> cb, id<MTLTexture> tex, uint8_t *dst, uint64_t cap, uint64_t *out_len) {
    id<MTLBuffer> px = slime_encode_readback(cb, tex); if (!px) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "cannot allocate Metal texture readback resources"); return; }
    [cb commit]; [cb waitUntilCompleted]; if (cb.status != MTLCommandBufferStatusCompleted) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "Metal texture readback failed"); return; }
    uint64_t len = (uint64_t)px.length; if (!slime_gpu_check_out_buf(len, dst, cap, out_len)) return;
    if (g_rt_inproc) { if (len > 0) memcpy(dst, px.contents, (size_t)len); return; }
    printf("OK %zu\n", (size_t)len); if (len > 0) fwrite(px.contents, 1, (size_t)len, stdout); fflush(stdout);
}
static void do_create_tex(uint32_t rid, uint32_t w, uint32_t h, const char *fmt) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); return; }
    MTLPixelFormat pf = parse_pixel_format(fmt); int slot; SLIME_GPU_FIND_FREE(g_texs, SLIME_GPU_MAX_TEXTURES, alive, slot);
    if (pf == MTLPixelFormatInvalid || !w || !h) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "unsupported texture format or zero size"); return; }
    if (slot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "texture table full"); return; }
    MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:pf width:w height:h mipmapped:NO];
    td.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite; td.storageMode = MTLStorageModePrivate;
    id<MTLTexture> tex = [g_dev newTextureWithDescriptor:td]; if (!tex) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "newTextureWithDescriptor returned nil"); return; }
    g_texs[slot] = (TexSlot){ .alive = 1, .id = rid, .tex = tex }; if (!g_rt_inproc) { puts("OK texture_created"); fflush(stdout); }
}
static void do_read_tex(uint32_t tex_id, uint8_t *dst, uint64_t cap, uint64_t *out_len) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); return; }
    TexSlot *t = find_tex(tex_id); if (!t) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown texture id"); return; }
    id<MTLCommandBuffer> cb = [g_queues[0] commandBuffer]; if (!cb) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "commandBuffer returned nil"); return; }
    emit_texture_result(cb, t->tex, dst, cap, out_len);
}
static void do_render_quad(uint32_t w, uint32_t h, NSString *vs, NSString *fs, NSString *src, uint8_t *dst, uint64_t cap, uint64_t *out_len) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); return; }
    uint64_t total = 0; if (!slime_gpu_check_tex_bytes(w, h, 4u, &total)) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "RENDER_QUAD dimensions invalid"); return; }
    if (!slime_gpu_check_out_buf(total, dst, cap, out_len)) return;
    if (!vs || !fs || !src) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "short or invalid UTF-8 shader payload"); return; }
    NSError *err = nil; id<MTLLibrary> lib = [g_dev newLibraryWithSource:src options:compile_opts(g_math_mode) error:&err];
    id<MTLFunction> vfn = lib ? [lib newFunctionWithName:vs] : nil, ffn = lib ? [lib newFunctionWithName:fs] : nil;
    if (!vfn || !ffn) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, err.localizedDescription.UTF8String ?: "render entry point not found"); return; }
    MTLRenderPipelineDescriptor *rpd = [[MTLRenderPipelineDescriptor alloc] init]; rpd.vertexFunction = vfn; rpd.fragmentFunction = ffn; rpd.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA8Unorm;
    id<MTLRenderPipelineState> rps = [g_dev newRenderPipelineStateWithDescriptor:rpd error:&err];
    MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:w height:h mipmapped:NO];
    td.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead; td.storageMode = MTLStorageModePrivate;
    id<MTLTexture> target = rps ? [g_dev newTextureWithDescriptor:td] : nil;
    if (!target) { slime_gpu_reply_err(rps ? SLIME_GPU_ERR_OOM : SLIME_GPU_ERR_SHADER, err ? err.localizedDescription.UTF8String : "render target allocation failed"); return; }
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor]; pass.colorAttachments[0].texture = target;
    pass.colorAttachments[0].loadAction = MTLLoadActionClear; pass.colorAttachments[0].storeAction = MTLStoreActionStore; pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 1);
    id<MTLCommandBuffer> cb = [g_queues[0] commandBuffer]; id<MTLRenderCommandEncoder> re = [cb renderCommandEncoderWithDescriptor:pass];
    if (!re) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "Metal render encoder unavailable"); return; }
    [re setRenderPipelineState:rps]; [re drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4]; [re endEncoding]; emit_texture_result(cb, target, dst, cap, out_len);
}
#ifdef SLIME_GPU_LIB
SLIME_GPU_EXPORT int slime_gpu_inproc_init(char *probe, size_t pcap, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); g_rt_probe_buf = probe; g_rt_probe_cap = pcap; reset_resources(); g_device_lost = 0; g_inject_queue_fault = 0; g_math_mode = 0; g_next_fence = 1; g_epoch = 1; g_dev = MTLCreateSystemDefaultDevice(); if (!g_dev) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no Apple Metal device available"); g_rt_probe_buf = NULL; return slime_gpu_end_inproc(); } if (!init_queues()) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "failed creating Metal command queues"); g_rt_probe_buf = NULL; return slime_gpu_end_inproc(); } handle_probe(); g_rt_probe_buf = NULL; g_rt_probe_cap = 0; return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT void slime_gpu_inproc_shutdown(void) { @autoreleasepool { for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) if (g_fences[i].active && g_fences[i].cb) [g_fences[i].cb waitUntilCompleted]; reset_resources(); for (int i = 0; i < SLIME_GPU_MAX_QUEUES; i++) { g_queues[i] = nil; g_events[i] = nil; } g_dev = nil; g_device_lost = 0; g_inject_queue_fault = 0; g_math_mode = 0; g_next_fence = 1; g_epoch = 1; } }
SLIME_GPU_EXPORT int slime_gpu_inproc_math_mode(const char *mode, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); do_math_mode(mode ? mode : ""); return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT int slime_gpu_inproc_fault(const char *mode, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); slime_gpu_apply_fault(mode, &g_inject_queue_fault, &g_device_lost); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_recover(uint64_t *epoch, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); do_recover(epoch); return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT int slime_gpu_inproc_alloc(uint32_t id, uint64_t bytes, uint32_t usage, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); do_alloc(id, bytes, usage); return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT int slime_gpu_inproc_free(uint32_t id, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); do_free(id); return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT int slime_gpu_inproc_write(uint32_t id, uint64_t off, const uint8_t *src, uint64_t len, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); if (g_device_lost) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); else { BufSlot *b = find_buf(id); if (!b) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); else if (off > b->bytes || len > b->bytes - off || (len > 0 && !src)) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "WRITE range out of bounds"); else if (len > 0) memcpy((uint8_t *)b->buf.contents + off, src, (size_t)len); } return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_read(uint32_t id, uint64_t off, uint8_t *dst, uint64_t len, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); if (g_device_lost) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); else { BufSlot *b = find_buf(id); if (!b) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); else if (off > b->bytes || len > b->bytes - off || (len > 0 && !dst)) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "READ range out of bounds"); else if (len > 0) memcpy(dst, (const uint8_t *)b->buf.contents + off, (size_t)len); } return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_compile(uint32_t pid, uint32_t tx, uint32_t ty, uint32_t tz, const char *entry, const uint8_t *src, uint32_t src_len, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); do_compile(pid, tx, ty, tz, entry ? [NSString stringWithUTF8String:entry] : nil, src ? [[NSString alloc] initWithBytes:src length:src_len encoding:NSUTF8StringEncoding] : nil); return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT int slime_gpu_inproc_dispatch(const SlimeGpuInprocDispatch *in, uint64_t *fence, uint64_t *gpu_ns, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); if (g_device_lost) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); else if (g_inject_queue_fault) { g_inject_queue_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected Metal queue fault"); } else { SlimeGpuDispatch d; if (slime_gpu_fill_dispatch(in, SLIME_GPU_MAX_QUEUES, 30, 32, &d)) do_dispatch(&d, fence, gpu_ns); } return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT int slime_gpu_inproc_copy(uint32_t qidx, int async_mode, uint32_t dst_id, uint64_t dst_off, uint32_t src_id, uint64_t src_off, uint64_t len, const uint64_t *waits, uint32_t nwaits, uint64_t *fence, uint64_t *gpu_ns, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); do_copy(qidx, async_mode, dst_id, dst_off, src_id, src_off, len, waits, nwaits, fence, gpu_ns); return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT int slime_gpu_inproc_poll(uint64_t fence, int *done, uint64_t *gpu_ns, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); if (g_device_lost) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); else { FenceSlot *fs = find_fence(fence); if (fs) reply_fence(fs, true, done, gpu_ns); else slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); } return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT int slime_gpu_inproc_wait(uint64_t fence, uint64_t *gpu_ns, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); if (g_device_lost) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); else { FenceSlot *fs = find_fence(fence); if (fs) reply_fence(fs, false, NULL, gpu_ns); else slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); } return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT int slime_gpu_inproc_create_tex(uint32_t tex_id, uint32_t w, uint32_t h, const char *fmt, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); do_create_tex(tex_id, w, h, fmt); return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT int slime_gpu_inproc_read_tex(uint32_t tex_id, uint8_t *dst, uint64_t cap, uint64_t *out_len, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); do_read_tex(tex_id, dst, cap, out_len); return slime_gpu_end_inproc(); } }
SLIME_GPU_EXPORT int slime_gpu_inproc_render_quad(uint32_t w, uint32_t h, const char *vs_entry, const char *fs_entry, const uint8_t *src, uint32_t src_len, uint8_t *dst, uint64_t cap, uint64_t *out_len, char *err, size_t ecap) { @autoreleasepool { slime_gpu_begin_inproc(err, ecap); do_render_quad(w, h, vs_entry ? [NSString stringWithUTF8String:vs_entry] : nil, fs_entry ? [NSString stringWithUTF8String:fs_entry] : nil, (src && src_len > 0) ? [[NSString alloc] initWithBytes:src length:src_len encoding:NSUTF8StringEncoding] : nil, dst, cap, out_len); return slime_gpu_end_inproc(); } }
#else
static NSString *read_text(uint32_t len) { char *b = slime_gpu_read_cstr(len); return b ? [[NSString alloc] initWithBytesNoCopy:b length:len encoding:NSUTF8StringEncoding freeWhenDone:YES] : nil; }
static void handle_render_quad(const char *line) {
    uint32_t w = 0, h = 0, vl = 0, fl = 0, sl = 0; if (sscanf(line, "%*s %u %u %u %u %u", &w, &h, &vl, &fl, &sl) != 5 || !w || !h) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad RENDER_QUAD syntax"); return; }
    NSString *vs = read_text(vl), *fs = read_text(fl), *src = read_text(sl); do_render_quad(w, h, vs, fs, src, NULL, 0, NULL);
}
int main(void) {
    @autoreleasepool {
        g_dev = MTLCreateSystemDefaultDevice(); if (!g_dev) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no Apple Metal device available"); return 2; }
        if (!init_queues()) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "failed creating Metal command queues"); return 3; }
        char line[SLIME_GPU_CMD_LINE_CAP], cmd[64]; int rc;
        while ((rc = slime_gpu_read_cmd(line, sizeof(line), cmd)) != 0) @autoreleasepool {
            if (rc < 0) continue;
            if (strcmp(cmd, "QUIT") == 0) { reset_resources(); puts("OK bye"); fflush(stdout); return 0; }
            if (strcmp(cmd, "PROBE") == 0) { handle_probe(); continue; }
            if (strcmp(cmd, "MATH_MODE") == 0) { char m[32] = {0}; if (sscanf(line, "%*s %31s", m) != 1) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad MATH_MODE syntax"); else do_math_mode(m); continue; }
            if (strcmp(cmd, "FAULT") == 0) { slime_gpu_handle_fault(line, &g_inject_queue_fault, &g_device_lost); continue; }
            if (strcmp(cmd, "RECOVER") == 0) { do_recover(NULL); continue; }
            if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Metal device epoch is lost; call RECOVER"); continue; }
            if (strcmp(cmd, "ALLOC") == 0) { uint32_t rid = 0, u = 0; uint64_t b = 0; if (sscanf(line, "%*s %u %" SCNu64 " %u", &rid, &b, &u) != 3) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad ALLOC syntax"); else do_alloc(rid, b, u); continue; }
            if (strcmp(cmd, "FREE") == 0) { uint32_t id = 0; sscanf(line, "%*s %u", &id); do_free(id); continue; }
            if (strcmp(cmd, "WRITE") == 0 || strcmp(cmd, "READ") == 0) {
                int w = (cmd[0] == 'W'); uint32_t id = 0; uint64_t off = 0, len = 0;
                if (sscanf(line, "%*s %u %" SCNu64 " %" SCNu64, &id, &off, &len) != 3) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, w ? "bad WRITE syntax" : "bad READ syntax"); continue; }
                uint8_t *tmp = w ? slime_gpu_read_bytes((size_t)len) : NULL; if (w && len > 0 && !tmp) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "short stdin payload in WRITE"); continue; }
                BufSlot *b = find_buf(id); if (!b) { free(tmp); slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); continue; }
                if (off > b->bytes || len > b->bytes - off) { free(tmp); slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, w ? "WRITE range out of bounds" : "READ range out of bounds"); continue; }
                if (w) { if (len > 0) memcpy((uint8_t *)b->buf.contents + off, tmp, (size_t)len); free(tmp); puts("OK written"); } else { printf("OK %" PRIu64 "\n", len); if (len > 0) fwrite((const uint8_t *)b->buf.contents + off, 1, (size_t)len, stdout); }
                fflush(stdout); continue;
            }
            if (strcmp(cmd, "CREATE_TEX") == 0) { uint32_t rid = 0, w = 0, h = 0; char fmt[32] = {0}; if (sscanf(line, "%*s %u %u %u %31s", &rid, &w, &h, fmt) != 4) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad CREATE_TEX syntax"); else do_create_tex(rid, w, h, fmt); continue; }
            if (strcmp(cmd, "READ_TEX") == 0) { uint32_t id = 0; sscanf(line, "%*s %u", &id); do_read_tex(id, NULL, 0, NULL); continue; }
            if (strcmp(cmd, "COMPILE") == 0) { uint32_t pid = 0, tx = 1, ty = 1, tz = 1, el = 0, sl = 0; if (sscanf(line, "%*s %u %u %u %u %u %u", &pid, &tx, &ty, &tz, &el, &sl) != 6) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad COMPILE syntax"); else { NSString *en = read_text(el), *msl = read_text(sl); do_compile(pid, tx, ty, tz, en, msl); } continue; }
            if (strcmp(cmd, "COPY") == 0) { char *p = line + strlen(cmd); uint32_t q = (uint32_t)strtoul(p, &p, 10); int am = (int)strtol(p, &p, 10); uint32_t di = (uint32_t)strtoul(p, &p, 10); uint64_t dof = strtoull(p, &p, 10); uint32_t si = (uint32_t)strtoul(p, &p, 10); uint64_t sof = strtoull(p, &p, 10), len = strtoull(p, &p, 10); uint32_t nw = (uint32_t)strtoul(p, &p, 10); uint64_t wf[SLIME_GPU_MAX_DISPATCH_WAITS]; for (uint32_t i = 0; i < nw && i < SLIME_GPU_MAX_DISPATCH_WAITS; i++) wf[i] = strtoull(p, &p, 10); do_copy(q, am, di, dof, si, sof, len, wf, nw, NULL, NULL); continue; }
            if (strcmp(cmd, "DISPATCH") == 0) { if (g_inject_queue_fault) { g_inject_queue_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected Metal queue fault"); continue; } SlimeGpuDispatch d; if (slime_gpu_parse_dispatch(line + strlen(cmd), SLIME_GPU_MAX_QUEUES, 30, 32, &d)) do_dispatch(&d, NULL, NULL); continue; }
            if (strcmp(cmd, "POLL") == 0 || strcmp(cmd, "WAIT") == 0) { uint64_t f = 0; sscanf(line, "%*s %" SCNu64, &f); FenceSlot *fs = find_fence(f); if (fs) reply_fence(fs, cmd[0] == 'P', NULL, NULL); else slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); continue; }
            if (strcmp(cmd, "RENDER_QUAD") == 0) { handle_render_quad(line); continue; }
            slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "unknown runtime command");
        }
    }
    return 0;
}
#endif
