/* Direct3D 12 native runtime for Slime (`slime-gpu` G06 / G08 / T05).
 * Supports stdio RPC and optional in-process zero-RPC shared library (`-DSLIME_GPU_LIB`). */
#include "slime_gpu_rpc_common.h"

#if !defined(_WIN32)
#ifdef SLIME_GPU_LIB
SLIME_GPU_INPROC_STUBS("D3D12 runtime requires Windows with a Direct3D 12 adapter")
#else
int main(void) { return slime_gpu_stub_main("D3D12 runtime requires Windows with a Direct3D 12 adapter"); }
#endif
#else
#define COBJMACROS
#if defined(__MINGW32__) && !defined(WIDL_C_INLINE_WRAPPERS)
#define WIDL_C_INLINE_WRAPPERS
#endif
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <d3dcompiler.h>

typedef struct { int alive; uint32_t id, usage; uint64_t bytes; ID3D12Resource *gpu, *up, *rb; D3D12_RESOURCE_STATES state; } D3DBuf;
typedef struct { int alive; uint32_t id, w, h, bpp; DXGI_FORMAT fmt; ID3D12Resource *res; D3D12_RESOURCE_STATES state; } D3DTex;
typedef struct { int alive; uint32_t id, tx, ty, tz; ID3D12PipelineState *pso; } D3DPipe;
typedef struct { int active, has_ts, ts_done; uint64_t fence_id, gpu_ns; ID3D12CommandAllocator *alloc; ID3D12GraphicsCommandList *cmd; ID3D12Resource *tmp, *ts_rb; ID3D12QueryHeap *qheap; } D3DFence;

static IDXGIFactory4 *g_factory = NULL; static IDXGIAdapter1 *g_adapter = NULL; static ID3D12Device *g_dev = NULL;
static ID3D12CommandQueue *g_queues[SLIME_GPU_MAX_QUEUES], *g_gfx_queue = NULL;
static ID3D12RootSignature *g_root_sig = NULL, *g_gfx_root_sig = NULL;
static ID3D12CommandSignature *g_indirect_sig = NULL; static ID3D12Fence *g_fence = NULL; static HANDLE g_fence_event = NULL;
static uint64_t g_epoch = 1, g_next_fence = 1, g_ts_freq = 0;
static int g_device_lost = 0, g_inject_fault = 0, g_math_mode = 0, g_has_timestamps = 0;
static D3DBuf g_bufs[SLIME_GPU_MAX_BUFFERS]; static D3DTex g_texs[SLIME_GPU_MAX_TEXTURES];
static D3DPipe g_pipes[SLIME_GPU_MAX_PIPELINES]; static D3DFence g_fences[SLIME_GPU_MAX_FENCES];

static D3DBuf *find_buf(uint32_t id) { SLIME_GPU_FIND_ID(g_bufs, SLIME_GPU_MAX_BUFFERS, alive, id, id); }
static D3DTex *find_tex(uint32_t id) { SLIME_GPU_FIND_ID(g_texs, SLIME_GPU_MAX_TEXTURES, alive, id, id); }
static D3DPipe *find_pipe(uint32_t id) { SLIME_GPU_FIND_ID(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, id, id); }
static D3DFence *find_fence(uint64_t f) { SLIME_GPU_FIND_ID(g_fences, SLIME_GPU_MAX_FENCES, active, fence_id, f); }
static void d3d_rel(void *p) { if (p) IUnknown_Release((IUnknown *)p); }
static void d3d_release_fence(D3DFence *fs) { d3d_rel(fs->cmd); d3d_rel(fs->alloc); d3d_rel(fs->tmp); d3d_rel(fs->ts_rb); d3d_rel(fs->qheap); *fs = (D3DFence){0}; }
static void reset_resources(void) {
    for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) if (g_fences[i].active) d3d_release_fence(&g_fences[i]);
    for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) if (g_pipes[i].alive) { d3d_rel(g_pipes[i].pso); g_pipes[i] = (D3DPipe){0}; }
    for (int i = 0; i < SLIME_GPU_MAX_TEXTURES; i++) if (g_texs[i].alive) { d3d_rel(g_texs[i].res); g_texs[i] = (D3DTex){0}; }
    for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) if (g_bufs[i].alive) { d3d_rel(g_bufs[i].gpu); d3d_rel(g_bufs[i].up); d3d_rel(g_bufs[i].rb); g_bufs[i] = (D3DBuf){0}; }
}
static void d3d_res_barrier(ID3D12GraphicsCommandList *cmd, ID3D12Resource *res, D3D12_RESOURCE_STATES *st, D3D12_RESOURCE_STATES dst) {
    if (*st == dst) return;
    D3D12_RESOURCE_BARRIER rb = { .Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, .Transition = { .pResource = res, .Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, .StateBefore = *st, .StateAfter = dst } };
    ID3D12GraphicsCommandList_ResourceBarrier(cmd, 1, &rb); *st = dst;
}
static void d3d_barrier(ID3D12GraphicsCommandList *cmd, D3DBuf *b, D3D12_RESOURCE_STATES dst) { d3d_res_barrier(cmd, b->gpu, &b->state, dst); }
static UINT hlsl_compile_flags(void) { return g_math_mode == 1 ? (D3DCOMPILE_IEEE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL0) : g_math_mode == 3 ? D3DCOMPILE_OPTIMIZATION_LEVEL3 : D3DCOMPILE_IEEE_STRICTNESS; }
static void do_math_mode(const char *m) {
    if (!slime_gpu_parse_math_mode(m, &g_math_mode)) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "MATH_MODE must be default, strict, safe, or fast"); return; }
    if (!g_rt_inproc) { printf("OK {\"math_mode\":\"%s\"}\n", m); fflush(stdout); }
}
static int d3d_wait_val(uint64_t val) {
    UINT64 cur = ID3D12Fence_GetCompletedValue(g_fence);
    if (cur == UINT64_MAX) return 0;
    return cur >= val || (SUCCEEDED(ID3D12Fence_SetEventOnCompletion(g_fence, val, g_fence_event)) && WaitForSingleObject(g_fence_event, INFINITE) == WAIT_OBJECT_0);
}
static void d3d_idle_q(ID3D12CommandQueue *q) { if (q && g_fence) { uint64_t v = g_next_fence++; if (SUCCEEDED(ID3D12CommandQueue_Signal(q, g_fence, v))) d3d_wait_val(v); } }
static void d3d_idle(void) { d3d_idle_q(g_queues[0]); d3d_idle_q(g_gfx_queue); }
static void shutdown_d3d12(void) {
    d3d_idle(); reset_resources();
    for (int i = 0; i < SLIME_GPU_MAX_QUEUES; i++) { d3d_rel(g_queues[i]); g_queues[i] = NULL; }
    d3d_rel(g_gfx_queue); g_gfx_queue = NULL; d3d_rel(g_indirect_sig); g_indirect_sig = NULL; d3d_rel(g_gfx_root_sig); g_gfx_root_sig = NULL; d3d_rel(g_root_sig); g_root_sig = NULL; d3d_rel(g_fence); g_fence = NULL;
    if (g_fence_event) { CloseHandle(g_fence_event); g_fence_event = NULL; }
    d3d_rel(g_dev); g_dev = NULL; d3d_rel(g_adapter); g_adapter = NULL; d3d_rel(g_factory); g_factory = NULL;
    g_device_lost = 0; g_inject_fault = 0; g_math_mode = 0; g_has_timestamps = 0; g_ts_freq = 0; g_epoch = 1; g_next_fence = 1;
}
static ID3D12Resource *create_buf_res(uint64_t bytes, D3D12_HEAP_TYPE ht, D3D12_RESOURCE_FLAGS flags, D3D12_RESOURCE_STATES init) {
    D3D12_HEAP_PROPERTIES hp = { .Type = ht }; ID3D12Resource *res = NULL;
    D3D12_RESOURCE_DESC rd = { .Dimension = D3D12_RESOURCE_DIMENSION_BUFFER, .Width = bytes, .Height = 1, .DepthOrArraySize = 1, .MipLevels = 1, .Format = DXGI_FORMAT_UNKNOWN, .SampleDesc = { 1, 0 }, .Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR, .Flags = flags };
    return SUCCEEDED(ID3D12Device_CreateCommittedResource(g_dev, &hp, D3D12_HEAP_FLAG_NONE, &rd, init, NULL, &IID_ID3D12Resource, (void **)&res)) ? res : NULL;
}
static int init_rs(const D3D12_ROOT_SIGNATURE_DESC *rsd, ID3D12RootSignature **out) {
    ID3DBlob *blob = NULL, *err = NULL;
    if (FAILED(D3D12SerializeRootSignature(rsd, D3D_ROOT_SIGNATURE_VERSION_1, &blob, &err))) { d3d_rel(err); return 0; }
    HRESULT hr = ID3D12Device_CreateRootSignature(g_dev, 0, ID3D10Blob_GetBufferPointer(blob), ID3D10Blob_GetBufferSize(blob), &IID_ID3D12RootSignature, (void **)out);
    d3d_rel(blob); d3d_rel(err); return SUCCEEDED(hr);
}
static int init_root_sig(void) {
    D3D12_ROOT_PARAMETER params[16];
    for (UINT i = 0; i < 16; i++) params[i] = (D3D12_ROOT_PARAMETER){ .ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV, .Descriptor = { .ShaderRegister = i, .RegisterSpace = 0 }, .ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL };
    D3D12_ROOT_SIGNATURE_DESC rsd = { .NumParameters = 16, .pParameters = params }, grsd = { .Flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT };
    D3D12_INDIRECT_ARGUMENT_DESC arg = { .Type = D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH };
    D3D12_COMMAND_SIGNATURE_DESC csd = { .ByteStride = 12, .NumArgumentDescs = 1, .pArgumentDescs = &arg };
    return init_rs(&rsd, &g_root_sig) && init_rs(&grsd, &g_gfx_root_sig) && SUCCEEDED(ID3D12Device_CreateCommandSignature(g_dev, &csd, NULL, &IID_ID3D12CommandSignature, (void **)&g_indirect_sig));
}
static int init_d3d12(void) {
    if (FAILED(CreateDXGIFactory1(&IID_IDXGIFactory4, (void **)&g_factory))) return 0;
    for (UINT i = 0; IDXGIFactory4_EnumAdapters1(g_factory, i, &g_adapter) != DXGI_ERROR_NOT_FOUND; i++) {
        DXGI_ADAPTER_DESC1 desc; IDXGIAdapter1_GetDesc1(g_adapter, &desc);
        if (!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) && SUCCEEDED(D3D12CreateDevice((IUnknown *)g_adapter, D3D_FEATURE_LEVEL_12_0, &IID_ID3D12Device, (void **)&g_dev))) break;
        IDXGIAdapter1_Release(g_adapter); g_adapter = NULL;
    }
    if (!g_dev) return 0;
    D3D12_COMMAND_QUEUE_DESC qd = { .Type = D3D12_COMMAND_LIST_TYPE_COMPUTE }, gqd = { .Type = D3D12_COMMAND_LIST_TYPE_DIRECT };
    for (int i = 0; i < SLIME_GPU_MAX_QUEUES; i++) if (FAILED(ID3D12Device_CreateCommandQueue(g_dev, &qd, &IID_ID3D12CommandQueue, (void **)&g_queues[i]))) return 0;
    if (FAILED(ID3D12Device_CreateCommandQueue(g_dev, &gqd, &IID_ID3D12CommandQueue, (void **)&g_gfx_queue))) return 0;
    if (SUCCEEDED(ID3D12CommandQueue_GetTimestampFrequency(g_queues[0], &g_ts_freq)) && g_ts_freq > 0) g_has_timestamps = 1;
    if (FAILED(ID3D12Device_CreateFence(g_dev, 0, D3D12_FENCE_FLAG_NONE, &IID_ID3D12Fence, (void **)&g_fence))) return 0;
    g_fence_event = CreateEvent(NULL, FALSE, FALSE, NULL);
    return g_fence_event != NULL && init_root_sig();
}
static void probe_d3d12(void) {
    DXGI_ADAPTER_DESC1 desc = {0}; if (g_adapter) IDXGIAdapter1_GetDesc1(g_adapter, &desc);
    char name[256] = "D3D12 Adapter", features[320]; WideCharToMultiByte(CP_UTF8, 0, desc.Description, -1, name, (int)sizeof(name), NULL, NULL);
    D3D12_FEATURE_DATA_D3D12_OPTIONS1 opts1 = {0}; int o1 = SUCCEEDED(ID3D12Device_CheckFeatureSupport(g_dev, D3D12_FEATURE_D3D12_OPTIONS1, &opts1, (UINT)sizeof(opts1)));
    D3D12_FEATURE_DATA_ARCHITECTURE1 arch1 = {0}; int a1 = SUCCEEDED(ID3D12Device_CheckFeatureSupport(g_dev, D3D12_FEATURE_ARCHITECTURE1, &arch1, (UINT)sizeof(arch1)));
    D3D12_FEATURE_DATA_D3D12_OPTIONS5 opts5 = {0}; int o5 = SUCCEEDED(ID3D12Device_CheckFeatureSupport(g_dev, D3D12_FEATURE_D3D12_OPTIONS5, &opts5, (UINT)sizeof(opts5)));
    uint32_t sg = (o1 && opts1.WaveOps && opts1.WaveLaneCountMin > 0) ? (uint32_t)opts1.WaveLaneCountMin : 0u;
    const char *cls = a1 ? (arch1.UMA ? "INTEGRATED_GPU" : "DISCRETE_GPU") : (desc.DedicatedVideoMemory > (512ULL << 20) ? "DISCRETE_GPU" : "INTEGRATED_GPU");
    snprintf(features, sizeof(features), "\"storage_atomics_u32\",\"storage_atomics_i32\",\"storage_textures\",\"indirect_dispatch\",\"async_readback\",\"multi_queue\"%s%s%s%s",
             g_has_timestamps ? ",\"timestamp_query\"" : "", (o1 && opts1.WaveOps) ? ",\"subgroups\",\"subgroup_ballot\",\"subgroup_arithmetic\",\"subgroup_shuffle\"" : "",
             (o1 && opts1.Int64ShaderOps) ? ",\"int64\"" : "", (o5 && opts5.RaytracingTier >= D3D12_RAYTRACING_TIER_1_1) ? ",\"ray_query\"" : "");
    SlimeGpuProbe p = { .backend = "d3d12", .device_name = name, .vendor = slime_gpu_vendor_name(desc.VendorId), .vendor_id = desc.VendorId, .device_id = desc.DeviceId,
        .architecture = "d3d12", .driver_version = "D3D12_FL12_0", .device_class = cls, .epoch = g_epoch,
        .max_buffer_bytes = (uint64_t)(desc.DedicatedVideoMemory ? desc.DedicatedVideoMemory : (256ULL << 20)),
        .max_workgroup_storage_bytes = 32768, .max_workgroup_x = 1024, .max_workgroup_y = 1024, .max_workgroup_z = 64,
        .max_queues = SLIME_GPU_MAX_QUEUES, .subgroup_size = sg, .features_json = features };
    slime_gpu_print_probe_json(&p);
}
static int d3d_check_alive(void) {
    if (g_device_lost || ID3D12Device_GetDeviceRemovedReason(g_dev) != S_OK) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "D3D12 device removed; call RECOVER"); return 0; }
    return 1;
}
static void d3d_create_ts_pair(ID3D12QueryHeap **out_qh, ID3D12Resource **out_rb) {
    *out_qh = NULL; *out_rb = NULL; if (!g_has_timestamps) return;
    D3D12_QUERY_HEAP_DESC qhd = { .Type = D3D12_QUERY_HEAP_TYPE_TIMESTAMP, .Count = 2 }; ID3D12QueryHeap *qh = NULL;
    if (FAILED(ID3D12Device_CreateQueryHeap(g_dev, &qhd, &IID_ID3D12QueryHeap, (void **)&qh))) return;
    ID3D12Resource *rb = create_buf_res(16, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
    if (!rb) { d3d_rel(qh); return; }
    *out_qh = qh; *out_rb = rb;
}
static uint64_t d3d_read_ts_ns(D3DFence *fs) {
    if (!fs->has_ts || !fs->ts_rb || !g_ts_freq) return 0;
    if (fs->ts_done) return fs->gpu_ns;
    void *ptr = NULL; D3D12_RANGE rng = { 0, 16 }, wr = { 0, 0 };
    if (SUCCEEDED(ID3D12Resource_Map(fs->ts_rb, 0, &rng, &ptr)) && ptr) {
        uint64_t t[2] = {0, 0}; memcpy(t, ptr, sizeof(t)); ID3D12Resource_Unmap(fs->ts_rb, 0, &wr);
        if (t[1] >= t[0]) fs->gpu_ns = (uint64_t)((double)(t[1] - t[0]) * (1.0e9 / (double)g_ts_freq));
        fs->ts_done = 1;
    }
    return fs->gpu_ns;
}
static int open_cmd_type(D3D12_COMMAND_LIST_TYPE t, ID3D12CommandAllocator **a, ID3D12GraphicsCommandList **c) {
    if (FAILED(ID3D12Device_CreateCommandAllocator(g_dev, t, &IID_ID3D12CommandAllocator, (void **)a))) return 0;
    if (FAILED(ID3D12Device_CreateCommandList(g_dev, 0, t, *a, NULL, &IID_ID3D12GraphicsCommandList, (void **)c))) { d3d_rel(*a); *a = NULL; return 0; }
    return 1;
}
static int exec_wait(ID3D12CommandQueue *q, ID3D12CommandAllocator *al, ID3D12GraphicsCommandList *cl, const char *err) {
    int ok = SUCCEEDED(ID3D12GraphicsCommandList_Close(cl));
    if (ok) { ID3D12CommandList *ls[1] = { (ID3D12CommandList *)cl }; ID3D12CommandQueue_ExecuteCommandLists(q, 1, ls); uint64_t v = g_next_fence++; ok = SUCCEEDED(ID3D12CommandQueue_Signal(q, g_fence, v)) && d3d_wait_val(v); if (!ok) g_device_lost = 1; }
    d3d_rel(cl); d3d_rel(al);
    if (!ok) slime_gpu_reply_err(g_device_lost ? SLIME_GPU_ERR_DEVICE_LOST : SLIME_GPU_ERR_QUEUE_FAULT, err);
    return ok;
}
static int submit_cmd(uint32_t qidx, ID3D12CommandAllocator *al, ID3D12GraphicsCommandList *cl, ID3D12Resource *tmp, ID3D12QueryHeap *qh, ID3D12Resource *ts_rb, int async_mode, uint64_t *out_f, uint64_t *out_ns) {
    if (FAILED(ID3D12GraphicsCommandList_Close(cl))) { d3d_rel(ts_rb); d3d_rel(qh); d3d_rel(tmp); d3d_rel(cl); d3d_rel(al); slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "cmd Close failed"); return 0; }
    ID3D12CommandList *ls[1] = { (ID3D12CommandList *)cl }; ID3D12CommandQueue_ExecuteCommandLists(g_queues[qidx], 1, ls);
    int fslot; SLIME_GPU_FIND_FREE(g_fences, SLIME_GPU_MAX_FENCES, active, fslot);
    if (fslot < 0) for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) if (ID3D12Fence_GetCompletedValue(g_fence) >= g_fences[i].fence_id) { d3d_release_fence(&g_fences[i]); fslot = i; break; }
    uint64_t fid = g_next_fence++;
    if (fslot < 0 || FAILED(ID3D12CommandQueue_Signal(g_queues[qidx], g_fence, fid))) { d3d_rel(ts_rb); d3d_rel(qh); d3d_rel(tmp); d3d_rel(cl); d3d_rel(al); slime_gpu_reply_err(fslot < 0 ? SLIME_GPU_ERR_OOM : SLIME_GPU_ERR_QUEUE_FAULT, fslot < 0 ? "D3D12 fence table full" : "Signal failed"); return 0; }
    g_fences[fslot] = (D3DFence){ 1, qh && ts_rb, 0, fid, 0, al, cl, tmp, ts_rb, qh };
    if (out_f) *out_f = fid;
    if (async_mode) { if (out_ns) *out_ns = 0; if (!g_rt_inproc) { printf("OK {\"fence\":%" PRIu64 "}\n", fid); fflush(stdout); } }
    else { if (!d3d_wait_val(fid)) { g_device_lost = 1; slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "fence wait failed"); return 0; } uint64_t ns = d3d_read_ts_ns(&g_fences[fslot]); if (out_ns) *out_ns = ns; if (!g_rt_inproc) { printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", fid, ns); fflush(stdout); } }
    return 1;
}
static void do_alloc(uint32_t id, uint64_t bytes, uint32_t usage) {
    if (!d3d_check_alive()) return;
    if (!bytes) bytes = 4;
    int slot; SLIME_GPU_FIND_FREE(g_bufs, SLIME_GPU_MAX_BUFFERS, alive, slot);
    if (slot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "buffer table full"); return; }
    ID3D12Resource *gpu = create_buf_res(bytes, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
    ID3D12Resource *up = create_buf_res(bytes, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
    ID3D12Resource *rb = create_buf_res(bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
    if (!gpu || !up || !rb) { d3d_rel(gpu); d3d_rel(up); d3d_rel(rb); slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "CreateCommittedResource failed"); return; }
    g_bufs[slot] = (D3DBuf){ 1, id, usage, bytes, gpu, up, rb, D3D12_RESOURCE_STATE_COMMON };
    if (!g_rt_inproc) { printf("OK {\"allocated\":%" PRIu64 "}\n", bytes); fflush(stdout); }
}
static void do_rw_buf(uint32_t id, uint64_t off, uint64_t len, const uint8_t *wsrc, uint8_t *rdst, int is_w) {
    if (!d3d_check_alive()) return;
    D3DBuf *b = find_buf(id);
    if (!b || off > b->bytes || len > b->bytes - off || (len && (is_w ? !wsrc : !rdst))) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid buffer/range"); return; }
    if (!len) return;
    void *ptr = NULL; D3D12_RANGE rng = { (SIZE_T)off, (SIZE_T)(off + len) };
    if (is_w) { if (FAILED(ID3D12Resource_Map(b->up, 0, NULL, &ptr)) || !ptr) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "upload Map failed"); return; } memcpy((uint8_t *)ptr + off, wsrc, (size_t)len); ID3D12Resource_Unmap(b->up, 0, NULL); }
    ID3D12CommandAllocator *al = NULL; ID3D12GraphicsCommandList *cl = NULL;
    if (!open_cmd_type(D3D12_COMMAND_LIST_TYPE_COMPUTE, &al, &cl)) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "open_cmd failed"); return; }
    d3d_barrier(cl, b, is_w ? D3D12_RESOURCE_STATE_COPY_DEST : D3D12_RESOURCE_STATE_COPY_SOURCE);
    if (is_w) ID3D12GraphicsCommandList_CopyBufferRegion(cl, b->gpu, off, b->up, off, len); else ID3D12GraphicsCommandList_CopyBufferRegion(cl, b->rb, off, b->gpu, off, len);
    d3d_barrier(cl, b, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    if (!exec_wait(g_queues[0], al, cl, "D3D12 read/write fence failed")) return;
    if (!is_w) { if (FAILED(ID3D12Resource_Map(b->rb, 0, &rng, &ptr)) || !ptr) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "readback Map failed"); return; } memcpy(rdst, (const uint8_t *)ptr + off, (size_t)len); ID3D12Resource_Unmap(b->rb, 0, NULL); }
}
static ID3DBlob *compile_hlsl(const uint8_t *src, uint32_t slen, const char *entry, const char *target) {
    ID3DBlob *code = NULL, *err = NULL;
    if (FAILED(D3DCompile(src, slen, "slime.hlsl", NULL, NULL, entry, target, hlsl_compile_flags(), 0, &code, &err)) || !code) {
        slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, err ? (const char *)ID3D10Blob_GetBufferPointer(err) : "D3DCompile failed"); d3d_rel(err); return NULL;
    }
    d3d_rel(err); return code;
}
static void do_compile(uint32_t id, uint32_t tx, uint32_t ty, uint32_t tz, const char *entry, const uint8_t *hlsl, uint32_t slen) {
    if (!d3d_check_alive()) return;
    if (!entry || !hlsl || !slen) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "short HLSL payload"); return; }
    ID3DBlob *code = compile_hlsl(hlsl, slen, entry, "cs_5_0"); if (!code) return;
    D3D12_COMPUTE_PIPELINE_STATE_DESC desc = { .pRootSignature = g_root_sig, .CS = { ID3D10Blob_GetBufferPointer(code), ID3D10Blob_GetBufferSize(code) } };
    ID3D12PipelineState *pso = NULL; HRESULT hr = ID3D12Device_CreateComputePipelineState(g_dev, &desc, &IID_ID3D12PipelineState, (void **)&pso); d3d_rel(code);
    if (FAILED(hr) || !pso) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "CreateComputePipelineState failed"); return; }
    int slot; SLIME_GPU_FIND_FREE(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, slot);
    if (slot < 0) { d3d_rel(pso); slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "pipeline table full"); return; }
    g_pipes[slot] = (D3DPipe){ 1, id, tx, ty, tz, pso };
    if (!g_rt_inproc) { printf("OK {\"pipeline_id\":%u}\n", id); fflush(stdout); }
}
static void do_create_tex(uint32_t id, uint32_t w, uint32_t h, const char *fmt_s) {
    static const DXGI_FORMAT fmts[5] = { DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32_SINT, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R32G32B32A32_FLOAT };
    if (!d3d_check_alive()) return;
    uint32_t bpp = 0; int fc = slime_gpu_parse_tex_fmt_code(fmt_s, &bpp);
    if (fc < 0 || !w || !h) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "unsupported texture format or zero size"); return; }
    int slot; SLIME_GPU_FIND_FREE(g_texs, SLIME_GPU_MAX_TEXTURES, alive, slot);
    if (slot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "texture table full"); return; }
    D3D12_HEAP_PROPERTIES hp = { .Type = D3D12_HEAP_TYPE_DEFAULT }; ID3D12Resource *res = NULL;
    D3D12_RESOURCE_DESC rd = { .Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D, .Width = w, .Height = h, .DepthOrArraySize = 1, .MipLevels = 1, .Format = fmts[fc], .SampleDesc = { 1, 0 }, .Layout = D3D12_TEXTURE_LAYOUT_UNKNOWN, .Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS };
    if (FAILED(ID3D12Device_CreateCommittedResource(g_dev, &hp, D3D12_HEAP_FLAG_NONE, &rd, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, NULL, &IID_ID3D12Resource, (void **)&res)) || !res) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "CreateCommittedResource texture failed"); return; }
    g_texs[slot] = (D3DTex){ 1, id, w, h, bpp, fmts[fc], res, D3D12_RESOURCE_STATE_UNORDERED_ACCESS };
    if (!g_rt_inproc) { puts("OK texture_created"); fflush(stdout); }
}
static void d3d_readback_tex2d(ID3D12CommandQueue *q, D3D12_COMMAND_LIST_TYPE qt, ID3D12Resource *res, D3D12_RESOURCE_STATES *st, D3D12_RESOURCE_STATES restore, uint32_t w, uint32_t h, uint32_t bpp, DXGI_FORMAT fmt, uint8_t *dst, uint64_t cap, uint64_t *out_len) {
    uint64_t total = 0; if (!slime_gpu_check_tex_bytes(w, h, bpp, &total)) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "texture byte size overflow"); return; }
    uint64_t row = (uint64_t)w * bpp, pitch = row <= UINT_MAX - 255u ? ((row + 255u) & ~(uint64_t)255u) : 0;
    if (!pitch || pitch > UINT64_MAX / h) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "texture readback size overflow"); return; }
    if (!slime_gpu_check_out_buf(total, dst, cap, out_len)) return;
    ID3D12Resource *rb = create_buf_res(pitch * h, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
    ID3D12CommandAllocator *al = NULL; ID3D12GraphicsCommandList *cl = NULL;
    if (!rb || !open_cmd_type(qt, &al, &cl)) { d3d_rel(rb); slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "texture readback setup failed"); return; }
    d3d_res_barrier(cl, res, st, D3D12_RESOURCE_STATE_COPY_SOURCE);
    D3D12_TEXTURE_COPY_LOCATION src_loc = { .pResource = res, .Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, .SubresourceIndex = 0 };
    D3D12_TEXTURE_COPY_LOCATION dst_loc = { .pResource = rb, .Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, .PlacedFootprint = { .Offset = 0, .Footprint = { .Format = fmt, .Width = w, .Height = h, .Depth = 1, .RowPitch = (UINT)pitch } } };
    ID3D12GraphicsCommandList_CopyTextureRegion(cl, &dst_loc, 0, 0, 0, &src_loc, NULL);
    d3d_res_barrier(cl, res, st, restore);
    if (!exec_wait(q, al, cl, "READ_TEX wait failed")) { d3d_rel(rb); return; }
    void *ptr = NULL; D3D12_RANGE rng = { 0, (SIZE_T)(pitch * h) }, wr = { 0, 0 };
    if (FAILED(ID3D12Resource_Map(rb, 0, &rng, &ptr)) || !ptr) { d3d_rel(rb); slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "READ_TEX Map failed"); return; }
    if (g_rt_inproc) for (uint32_t y = 0; y < h; y++) memcpy(dst + (size_t)y * (size_t)row, (const uint8_t *)ptr + (size_t)y * (size_t)pitch, (size_t)row);
    else { printf("OK %" PRIu64 "\n", total); for (uint32_t y = 0; y < h; y++) fwrite((const uint8_t *)ptr + (size_t)y * (size_t)pitch, 1, (size_t)row, stdout); fflush(stdout); }
    ID3D12Resource_Unmap(rb, 0, &wr); d3d_rel(rb);
}
static void do_read_tex(uint32_t id, uint8_t *dst, uint64_t cap, uint64_t *out_len) {
    if (!d3d_check_alive()) return;
    D3DTex *t = find_tex(id); if (!t) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown texture id"); return; }
    d3d_readback_tex2d(g_queues[0], D3D12_COMMAND_LIST_TYPE_COMPUTE, t->res, &t->state, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, t->w, t->h, t->bpp, t->fmt, dst, cap, out_len);
}
static void do_render_quad(uint32_t w, uint32_t h, const char *vs_e, const char *fs_e, const uint8_t *hlsl, uint32_t slen, uint8_t *dst, uint64_t cap, uint64_t *out_len) {
    if (!d3d_check_alive()) return;
    uint64_t total = 0; if (!slime_gpu_check_tex_bytes(w, h, 4u, &total)) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "invalid RENDER_QUAD dimensions"); return; }
    if (!slime_gpu_check_out_buf(total, dst, cap, out_len)) return;
    if (!vs_e || !fs_e || !hlsl || !slen) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "invalid RENDER_QUAD shader payload"); return; }
    ID3DBlob *vsb = compile_hlsl(hlsl, slen, vs_e, "vs_5_0"), *psb = vsb ? compile_hlsl(hlsl, slen, fs_e, "ps_5_0") : NULL;
    if (!psb) { d3d_rel(vsb); return; }
    D3D12_GRAPHICS_PIPELINE_STATE_DESC pd = { .pRootSignature = g_gfx_root_sig, .VS = { ID3D10Blob_GetBufferPointer(vsb), ID3D10Blob_GetBufferSize(vsb) }, .PS = { ID3D10Blob_GetBufferPointer(psb), ID3D10Blob_GetBufferSize(psb) },
        .BlendState = { .RenderTarget = { { .RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL } } }, .SampleMask = UINT_MAX,
        .RasterizerState = { .FillMode = D3D12_FILL_MODE_SOLID, .CullMode = D3D12_CULL_MODE_NONE, .DepthClipEnable = TRUE },
        .PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, .NumRenderTargets = 1, .RTVFormats = { DXGI_FORMAT_R8G8B8A8_UNORM }, .SampleDesc = { 1, 0 } };
    ID3D12PipelineState *pso = NULL; ID3D12Resource *rt = NULL; ID3D12DescriptorHeap *heap = NULL;
    HRESULT hr = ID3D12Device_CreateGraphicsPipelineState(g_dev, &pd, &IID_ID3D12PipelineState, (void **)&pso); d3d_rel(vsb); d3d_rel(psb);
    if (FAILED(hr) || !pso) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "CreateGraphicsPipelineState failed"); return; }
    D3D12_HEAP_PROPERTIES hp = { .Type = D3D12_HEAP_TYPE_DEFAULT }; D3D12_CLEAR_VALUE cv = { .Format = DXGI_FORMAT_R8G8B8A8_UNORM, .Color = { 0, 0, 0, 1 } };
    D3D12_RESOURCE_DESC rd = { .Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D, .Width = w, .Height = h, .DepthOrArraySize = 1, .MipLevels = 1, .Format = DXGI_FORMAT_R8G8B8A8_UNORM, .SampleDesc = { 1, 0 }, .Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET };
    D3D12_DESCRIPTOR_HEAP_DESC hd = { .Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV, .NumDescriptors = 1 };
    if (FAILED(ID3D12Device_CreateCommittedResource(g_dev, &hp, D3D12_HEAP_FLAG_NONE, &rd, D3D12_RESOURCE_STATE_RENDER_TARGET, &cv, &IID_ID3D12Resource, (void **)&rt)) || !rt || FAILED(ID3D12Device_CreateDescriptorHeap(g_dev, &hd, &IID_ID3D12DescriptorHeap, (void **)&heap)) || !heap) { d3d_rel(heap); d3d_rel(rt); d3d_rel(pso); slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "render target alloc failed"); return; }
    D3D12_CPU_DESCRIPTOR_HANDLE rtv = ID3D12DescriptorHeap_GetCPUDescriptorHandleForHeapStart(heap); ID3D12Device_CreateRenderTargetView(g_dev, rt, NULL, rtv);
    ID3D12CommandAllocator *al = NULL; ID3D12GraphicsCommandList *cl = NULL;
    if (!open_cmd_type(D3D12_COMMAND_LIST_TYPE_DIRECT, &al, &cl)) { d3d_rel(heap); d3d_rel(rt); d3d_rel(pso); slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "open graphics cmd failed"); return; }
    D3D12_VIEWPORT vp = { 0, 0, (FLOAT)w, (FLOAT)h, 0, 1 }; D3D12_RECT sc = { 0, 0, (LONG)w, (LONG)h }; const FLOAT clr[4] = { 0, 0, 0, 1 };
    ID3D12GraphicsCommandList_RSSetViewports(cl, 1, &vp); ID3D12GraphicsCommandList_RSSetScissorRects(cl, 1, &sc);
    ID3D12GraphicsCommandList_OMSetRenderTargets(cl, 1, &rtv, FALSE, NULL); ID3D12GraphicsCommandList_ClearRenderTargetView(cl, rtv, clr, 0, NULL);
    ID3D12GraphicsCommandList_SetGraphicsRootSignature(cl, g_gfx_root_sig); ID3D12GraphicsCommandList_SetPipelineState(cl, pso);
    ID3D12GraphicsCommandList_IASetPrimitiveTopology(cl, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP); ID3D12GraphicsCommandList_DrawInstanced(cl, 4, 1, 0, 0);
    D3D12_RESOURCE_STATES st = D3D12_RESOURCE_STATE_RENDER_TARGET;
    if (exec_wait(g_gfx_queue, al, cl, "RENDER_QUAD wait failed")) d3d_readback_tex2d(g_gfx_queue, D3D12_COMMAND_LIST_TYPE_DIRECT, rt, &st, D3D12_RESOURCE_STATE_RENDER_TARGET, w, h, 4, DXGI_FORMAT_R8G8B8A8_UNORM, dst, cap, out_len);
    d3d_rel(heap); d3d_rel(rt); d3d_rel(pso);
}
static void do_copy(uint32_t qidx, int async_mode, uint32_t dst_id, uint64_t dst_off, uint32_t src_id, uint64_t src_off, uint64_t len, const uint64_t *waits, uint32_t nwaits, uint64_t *out_f, uint64_t *out_ns) {
    if (!d3d_check_alive()) return;
    if (g_inject_fault) { g_inject_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected D3D12 queue fault"); return; }
    if (qidx >= SLIME_GPU_MAX_QUEUES || nwaits > SLIME_GPU_MAX_DISPATCH_WAITS) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "invalid COPY queue or wait count"); return; }
    D3DBuf *src = find_buf(src_id), *dst = find_buf(dst_id);
    if (!src || !dst) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown COPY buffer id"); return; }
    if (src_off > src->bytes || len > src->bytes - src_off || dst_off > dst->bytes || len > dst->bytes - dst_off) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "COPY range out of bounds"); return; }
    for (uint32_t i = 0; i < nwaits; i++) if (!d3d_wait_val(waits[i])) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "wait failed"); return; }
    ID3D12CommandAllocator *al = NULL; ID3D12GraphicsCommandList *cl = NULL; ID3D12Resource *stage = NULL, *ts_rb = NULL; ID3D12QueryHeap *qh = NULL;
    if (!open_cmd_type(D3D12_COMMAND_LIST_TYPE_COMPUTE, &al, &cl)) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "open_cmd failed"); return; }
    d3d_create_ts_pair(&qh, &ts_rb); if (qh) ID3D12GraphicsCommandList_EndQuery(cl, qh, D3D12_QUERY_TYPE_TIMESTAMP, 0);
    if (len > 0) {
        if (src_id == dst_id && src_off < dst_off + len && dst_off < src_off + len) {
            stage = create_buf_res(len, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST);
            if (!stage) { d3d_rel(ts_rb); d3d_rel(qh); d3d_rel(cl); d3d_rel(al); slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "staging COPY alloc failed"); return; }
            d3d_barrier(cl, src, D3D12_RESOURCE_STATE_COPY_SOURCE); ID3D12GraphicsCommandList_CopyBufferRegion(cl, stage, 0, src->gpu, src_off, len);
            D3D12_RESOURCE_BARRIER sb = { .Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, .Transition = { .pResource = stage, .Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, .StateBefore = D3D12_RESOURCE_STATE_COPY_DEST, .StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE } };
            ID3D12GraphicsCommandList_ResourceBarrier(cl, 1, &sb); d3d_barrier(cl, dst, D3D12_RESOURCE_STATE_COPY_DEST);
            ID3D12GraphicsCommandList_CopyBufferRegion(cl, dst->gpu, dst_off, stage, 0, len); d3d_barrier(cl, dst, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        } else { d3d_barrier(cl, src, D3D12_RESOURCE_STATE_COPY_SOURCE); d3d_barrier(cl, dst, D3D12_RESOURCE_STATE_COPY_DEST); ID3D12GraphicsCommandList_CopyBufferRegion(cl, dst->gpu, dst_off, src->gpu, src_off, len); d3d_barrier(cl, src, D3D12_RESOURCE_STATE_UNORDERED_ACCESS); d3d_barrier(cl, dst, D3D12_RESOURCE_STATE_UNORDERED_ACCESS); }
    }
    if (qh) { ID3D12GraphicsCommandList_EndQuery(cl, qh, D3D12_QUERY_TYPE_TIMESTAMP, 1); ID3D12GraphicsCommandList_ResolveQueryData(cl, qh, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, ts_rb, 0); }
    (void)submit_cmd(qidx, al, cl, stage, qh, ts_rb, async_mode, out_f, out_ns);
}
static void do_dispatch(const SlimeGpuDispatch *d, uint64_t *out_f, uint64_t *out_ns) {
    D3DPipe *ps = find_pipe(d->pipe_id); if (!ps) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "unknown pipeline id"); return; }
    for (uint32_t i = 0; i < d->nwaits; i++) if (!d3d_wait_val(d->wait_fences[i])) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "wait failed"); return; }
    ID3D12CommandAllocator *al = NULL; ID3D12GraphicsCommandList *cl = NULL; ID3D12QueryHeap *qh = NULL; ID3D12Resource *ts_rb = NULL;
    if (!open_cmd_type(D3D12_COMMAND_LIST_TYPE_COMPUTE, &al, &cl)) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "open_cmd failed"); return; }
    d3d_create_ts_pair(&qh, &ts_rb); if (qh) ID3D12GraphicsCommandList_EndQuery(cl, qh, D3D12_QUERY_TYPE_TIMESTAMP, 0);
    ID3D12GraphicsCommandList_SetPipelineState(cl, ps->pso); ID3D12GraphicsCommandList_SetComputeRootSignature(cl, g_root_sig);
    for (uint32_t i = 0; i < d->nbufs; i++) {
        D3DBuf *b = find_buf(d->buf_ids[i]);
        if (!b || d->buf_offs[i] > b->bytes) { d3d_rel(ts_rb); d3d_rel(qh); d3d_rel(cl); d3d_rel(al); slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid buffer binding"); return; }
        d3d_barrier(cl, b, D3D12_RESOURCE_STATE_UNORDERED_ACCESS); ID3D12GraphicsCommandList_SetComputeRootUnorderedAccessView(cl, i, ID3D12Resource_GetGPUVirtualAddress(b->gpu) + d->buf_offs[i]);
    }
    if (d->indirect) {
        D3DBuf *ab = find_buf((uint32_t)d->g0);
        if (!ab || d->g1 > ab->bytes || ab->bytes - d->g1 < 12) { d3d_rel(ts_rb); d3d_rel(qh); d3d_rel(cl); d3d_rel(al); slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid indirect args buffer"); return; }
        d3d_barrier(cl, ab, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT); ID3D12GraphicsCommandList_ExecuteIndirect(cl, g_indirect_sig, 1, ab->gpu, d->g1, NULL, 0);
    } else ID3D12GraphicsCommandList_Dispatch(cl, (UINT)d->g0, (UINT)d->g1, (UINT)d->g2);
    if (qh) { ID3D12GraphicsCommandList_EndQuery(cl, qh, D3D12_QUERY_TYPE_TIMESTAMP, 1); ID3D12GraphicsCommandList_ResolveQueryData(cl, qh, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, ts_rb, 0); }
    (void)submit_cmd(d->qidx, al, cl, NULL, qh, ts_rb, d->async_mode, out_f, out_ns);
}
#ifdef SLIME_GPU_LIB
SLIME_GPU_EXPORT int slime_gpu_inproc_init(char *probe, size_t pcap, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); g_rt_probe_buf = probe; g_rt_probe_cap = pcap; shutdown_d3d12(); if (!init_d3d12()) { shutdown_d3d12(); slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no physical Direct3D 12 device available"); } else probe_d3d12(); g_rt_probe_buf = NULL; g_rt_probe_cap = 0; return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT void slime_gpu_inproc_shutdown(void) { shutdown_d3d12(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_math_mode(const char *m, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_math_mode(m); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_fault(const char *m, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); slime_gpu_apply_fault(m, &g_inject_fault, &g_device_lost); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_recover(uint64_t *ep, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); d3d_idle(); reset_resources(); g_device_lost = 0; g_inject_fault = 0; g_epoch++; if (ep) *ep = g_epoch; return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_alloc(uint32_t id, uint64_t b, uint32_t u, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_alloc(id, b, u); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_free(uint32_t id, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); if (d3d_check_alive()) { D3DBuf *b = find_buf(id); if (!b) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); else { d3d_idle(); d3d_rel(b->gpu); d3d_rel(b->up); d3d_rel(b->rb); *b = (D3DBuf){0}; } } return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_write(uint32_t id, uint64_t off, const uint8_t *src, uint64_t len, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_rw_buf(id, off, len, src, NULL, 1); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_read(uint32_t id, uint64_t off, uint8_t *dst, uint64_t len, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_rw_buf(id, off, len, NULL, dst, 0); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_compile(uint32_t pid, uint32_t tx, uint32_t ty, uint32_t tz, const char *en, const uint8_t *src, uint32_t slen, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_compile(pid, tx, ty, tz, en, src, slen); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_dispatch(const SlimeGpuInprocDispatch *in, uint64_t *f, uint64_t *ns, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); if (d3d_check_alive()) { if (g_inject_fault) { g_inject_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected D3D12 queue fault"); } else { SlimeGpuDispatch d; if (slime_gpu_fill_dispatch(in, SLIME_GPU_MAX_QUEUES, 16, 0, &d)) do_dispatch(&d, f, ns); } } return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_copy(uint32_t q, int a, uint32_t di, uint64_t doff, uint32_t si, uint64_t soff, uint64_t len, const uint64_t *w, uint32_t nw, uint64_t *f, uint64_t *ns, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_copy(q, a, di, doff, si, soff, len, w, nw, f, ns); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_poll(uint64_t f, int *dn, uint64_t *ns, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); if (d3d_check_alive()) { D3DFence *fs = find_fence(f); if (!fs) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); else { int fin = (ID3D12Fence_GetCompletedValue(g_fence) >= f); if (dn) *dn = fin; if (ns) *ns = fin ? d3d_read_ts_ns(fs) : 0; } } return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_wait(uint64_t f, uint64_t *ns, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); if (d3d_check_alive()) { D3DFence *fs = find_fence(f); if (!fs) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); else if (!d3d_wait_val(f)) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "fence wait failed"); else if (ns) *ns = d3d_read_ts_ns(fs); } return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_create_tex(uint32_t id, uint32_t w, uint32_t h, const char *fmt, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_create_tex(id, w, h, fmt); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_read_tex(uint32_t id, uint8_t *dst, uint64_t cap, uint64_t *ol, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_read_tex(id, dst, cap, ol); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_render_quad(uint32_t w, uint32_t h, const char *vs, const char *fs, const uint8_t *src, uint32_t slen, uint8_t *dst, uint64_t cap, uint64_t *ol, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_render_quad(w, h, vs, fs, src, slen, dst, cap, ol); return slime_gpu_end_inproc(); }
#else
int main(void) {
    if (!init_d3d12()) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no physical Direct3D 12 device available"); return 2; }
    char line[SLIME_GPU_CMD_LINE_CAP], cmd[64]; int rc;
    while ((rc = slime_gpu_read_cmd(line, sizeof(line), cmd)) != 0) {
        if (rc < 0) continue;
        if (strcmp(cmd, "QUIT") == 0) { shutdown_d3d12(); puts("OK bye"); fflush(stdout); return 0; }
        if (strcmp(cmd, "PROBE") == 0) { probe_d3d12(); continue; }
        if (strcmp(cmd, "MATH_MODE") == 0) { char m[32] = {0}; if (sscanf(line, "%*s %31s", m) != 1) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad MATH_MODE syntax"); else do_math_mode(m); continue; }
        if (strcmp(cmd, "FAULT") == 0) { slime_gpu_handle_fault(line, &g_inject_fault, &g_device_lost); continue; }
        if (strcmp(cmd, "RECOVER") == 0) { d3d_idle(); reset_resources(); g_device_lost = 0; g_inject_fault = 0; g_epoch++; printf("OK {\"epoch\":%" PRIu64 "}\n", g_epoch); fflush(stdout); continue; }
        if (!d3d_check_alive()) continue;
        if (strcmp(cmd, "ALLOC") == 0) { uint32_t id = 0, u = 0; uint64_t b = 0; if (sscanf(line, "%*s %u %" SCNu64 " %u", &id, &b, &u) != 3) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad ALLOC syntax"); else do_alloc(id, b, u); continue; }
        if (strcmp(cmd, "FREE") == 0) { uint32_t id = 0; sscanf(line, "%*s %u", &id); D3DBuf *b = find_buf(id); if (!b) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); else { d3d_idle(); d3d_rel(b->gpu); d3d_rel(b->up); d3d_rel(b->rb); *b = (D3DBuf){0}; puts("OK freed"); fflush(stdout); } continue; }
        if (strcmp(cmd, "WRITE") == 0 || strcmp(cmd, "READ") == 0) {
            int w = (cmd[0] == 'W'); uint32_t id = 0; uint64_t off = 0, len = 0;
            if (sscanf(line, "%*s %u %" SCNu64 " %" SCNu64, &id, &off, &len) != 3) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad READ/WRITE syntax"); continue; }
            uint8_t *tmp = len ? (w ? slime_gpu_read_bytes((size_t)len) : (uint8_t *)malloc((size_t)len)) : NULL;
            if (len && !tmp) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, w ? "short WRITE payload" : "READ alloc failed"); continue; }
            g_rt_had_err = 0; do_rw_buf(id, off, len, w ? tmp : NULL, w ? NULL : tmp, w);
            if (!g_rt_had_err) { if (w) puts("OK written"); else { printf("OK %" PRIu64 "\n", len); if (len) fwrite(tmp, 1, (size_t)len, stdout); } fflush(stdout); }
            free(tmp); continue;
        }
        if (strcmp(cmd, "CREATE_TEX") == 0) { uint32_t id = 0, w = 0, h = 0; char fmt[32] = {0}; if (sscanf(line, "%*s %u %u %u %31s", &id, &w, &h, fmt) != 4) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad CREATE_TEX syntax"); else do_create_tex(id, w, h, fmt); continue; }
        if (strcmp(cmd, "READ_TEX") == 0) { uint32_t id = 0; sscanf(line, "%*s %u", &id); do_read_tex(id, NULL, 0, NULL); continue; }
        if (strcmp(cmd, "RENDER_QUAD") == 0) { uint32_t w = 0, h = 0, vl = 0, fl = 0, sl = 0; if (sscanf(line, "%*s %u %u %u %u %u", &w, &h, &vl, &fl, &sl) != 5 || !w || !h) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad RENDER_QUAD syntax"); else { char *vs = slime_gpu_read_cstr(vl), *fs = slime_gpu_read_cstr(fl); uint8_t *hl = slime_gpu_read_bytes(sl); do_render_quad(w, h, vs, fs, hl, sl, NULL, 0, NULL); free(vs); free(fs); free(hl); } continue; }
        if (strcmp(cmd, "COMPILE") == 0) { uint32_t id = 0, tx = 1, ty = 1, tz = 1, el = 0, sl = 0; if (sscanf(line, "%*s %u %u %u %u %u %u", &id, &tx, &ty, &tz, &el, &sl) != 6) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad COMPILE syntax"); else { char *en = slime_gpu_read_cstr(el); uint8_t *hl = slime_gpu_read_bytes(sl); do_compile(id, tx, ty, tz, en, hl, sl); free(en); free(hl); } continue; }
        if (strcmp(cmd, "COPY") == 0) { char *p = line + strlen(cmd); uint32_t q = (uint32_t)strtoul(p, &p, 10); int am = (int)strtol(p, &p, 10); uint32_t di = (uint32_t)strtoul(p, &p, 10); uint64_t dof = strtoull(p, &p, 10); uint32_t si = (uint32_t)strtoul(p, &p, 10); uint64_t sof = strtoull(p, &p, 10), len = strtoull(p, &p, 10); uint32_t nw = (uint32_t)strtoul(p, &p, 10); uint64_t wf[SLIME_GPU_MAX_DISPATCH_WAITS]; for (uint32_t i = 0; i < nw && i < SLIME_GPU_MAX_DISPATCH_WAITS; i++) wf[i] = strtoull(p, &p, 10); do_copy(q, am, di, dof, si, sof, len, wf, nw, NULL, NULL); continue; }
        if (strcmp(cmd, "DISPATCH") == 0) { if (g_inject_fault) { g_inject_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected D3D12 queue fault"); continue; } SlimeGpuDispatch d; if (slime_gpu_parse_dispatch(line + strlen(cmd), SLIME_GPU_MAX_QUEUES, 16, 0, &d)) do_dispatch(&d, NULL, NULL); continue; }
        if (strcmp(cmd, "POLL") == 0 || strcmp(cmd, "WAIT") == 0) {
            uint64_t f = 0; sscanf(line, "%*s %" SCNu64, &f); D3DFence *fs = find_fence(f);
            if (!fs) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); continue; }
            if (cmd[0] == 'P') { if (ID3D12Fence_GetCompletedValue(g_fence) >= f) printf("OK {\"done\":true,\"gpu_ns\":%" PRIu64 "}\n", d3d_read_ts_ns(fs)); else puts("OK {\"done\":false}"); }
            else { if (!d3d_wait_val(f)) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "fence wait failed"); continue; } printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", f, d3d_read_ts_ns(fs)); }
            fflush(stdout); continue;
        }
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "command unsupported on D3D12 runtime");
    }
    return 0;
}
#endif
#endif
