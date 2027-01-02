/* Direct3D 12 native runtime for Slime (`slime-gpu` G06 / G08 / T05).
 * Supports stdio RPC and optional in-process zero-RPC shared library (`-DSLIME_GPU_LIB`).
 * Non-Windows builds emit explicit unsupported stubs. */
#include "slime_gpu_rpc_common.h"

#if !defined(_WIN32)
#ifdef SLIME_GPU_LIB
SLIME_GPU_INPROC_STUBS("D3D12 runtime requires Windows with a Direct3D 12 adapter")
#else
int main(void) { return slime_gpu_stub_main("D3D12 runtime requires Windows with a Direct3D 12 adapter"); }
#endif
#else
#define COBJMACROS
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <d3dcompiler.h>

typedef struct { int alive; uint32_t id, usage; uint64_t bytes; ID3D12Resource *gpu, *up, *rb; D3D12_RESOURCE_STATES state; } D3DBuf;
typedef struct { int alive; uint32_t id, tx, ty, tz; ID3D12PipelineState *pso; } D3DPipe;
typedef struct { int active; uint64_t fence_id; ID3D12CommandAllocator *alloc; ID3D12GraphicsCommandList *cmd; ID3D12Resource *tmp; } D3DFence;

static IDXGIFactory4 *g_factory = NULL;
static IDXGIAdapter1 *g_adapter = NULL;
static ID3D12Device *g_dev = NULL;
static ID3D12CommandQueue *g_queues[SLIME_GPU_MAX_QUEUES];
static ID3D12RootSignature *g_root_sig = NULL;
static ID3D12CommandSignature *g_indirect_sig = NULL;
static ID3D12Fence *g_fence = NULL;
static HANDLE g_fence_event = NULL;
static uint64_t g_epoch = 1, g_next_fence = 1;
static int g_device_lost = 0, g_inject_fault = 0;
static D3DBuf g_bufs[SLIME_GPU_MAX_BUFFERS];
static D3DPipe g_pipes[SLIME_GPU_MAX_PIPELINES];
static D3DFence g_fences[SLIME_GPU_MAX_FENCES];

static D3DBuf *find_buf(uint32_t id) { SLIME_GPU_FIND_ID(g_bufs, SLIME_GPU_MAX_BUFFERS, alive, id, id); }
static D3DPipe *find_pipe(uint32_t id) { SLIME_GPU_FIND_ID(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, id, id); }
static D3DFence *find_fence(uint64_t f) { SLIME_GPU_FIND_ID(g_fences, SLIME_GPU_MAX_FENCES, active, fence_id, f); }
static void d3d_rel(void *p) { if (p) IUnknown_Release((IUnknown *)p); }
static void reset_resources(void) {
    for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) if (g_fences[i].active) { d3d_rel(g_fences[i].cmd); d3d_rel(g_fences[i].alloc); d3d_rel(g_fences[i].tmp); g_fences[i] = (D3DFence){0}; }
    for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) if (g_pipes[i].alive) { d3d_rel(g_pipes[i].pso); g_pipes[i] = (D3DPipe){0}; }
    for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) if (g_bufs[i].alive) { d3d_rel(g_bufs[i].gpu); d3d_rel(g_bufs[i].up); d3d_rel(g_bufs[i].rb); g_bufs[i] = (D3DBuf){0}; }
}
static void d3d_barrier(ID3D12GraphicsCommandList *cmd, D3DBuf *b, D3D12_RESOURCE_STATES dst) {
    if (b->state == dst) return;
    D3D12_RESOURCE_BARRIER rb = { .Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, .Transition = { .pResource = b->gpu, .Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, .StateBefore = b->state, .StateAfter = dst } };
    ID3D12GraphicsCommandList_ResourceBarrier(cmd, 1, &rb); b->state = dst;
}
static int d3d_wait_val(uint64_t val) {
    UINT64 cur = ID3D12Fence_GetCompletedValue(g_fence);
    if (cur == UINT64_MAX) return 0;
    if (cur >= val) return 1;
    return SUCCEEDED(ID3D12Fence_SetEventOnCompletion(g_fence, val, g_fence_event)) && WaitForSingleObject(g_fence_event, INFINITE) == WAIT_OBJECT_0;
}
static void d3d_idle(void) { if (g_queues[0] && g_fence) { uint64_t v = g_next_fence++; if (SUCCEEDED(ID3D12CommandQueue_Signal(g_queues[0], g_fence, v))) d3d_wait_val(v); } }
static void shutdown_d3d12(void) {
    d3d_idle(); reset_resources();
    for (int i = 0; i < SLIME_GPU_MAX_QUEUES; i++) { d3d_rel(g_queues[i]); g_queues[i] = NULL; }
    d3d_rel(g_indirect_sig); g_indirect_sig = NULL; d3d_rel(g_root_sig); g_root_sig = NULL; d3d_rel(g_fence); g_fence = NULL;
    if (g_fence_event) { CloseHandle(g_fence_event); g_fence_event = NULL; }
    d3d_rel(g_dev); g_dev = NULL; d3d_rel(g_adapter); g_adapter = NULL; d3d_rel(g_factory); g_factory = NULL;
    g_device_lost = 0; g_inject_fault = 0; g_epoch = 1; g_next_fence = 1;
}
static ID3D12Resource *create_buf_res(uint64_t bytes, D3D12_HEAP_TYPE ht, D3D12_RESOURCE_FLAGS flags, D3D12_RESOURCE_STATES init) {
    D3D12_HEAP_PROPERTIES hp = { .Type = ht };
    D3D12_RESOURCE_DESC rd = { .Dimension = D3D12_RESOURCE_DIMENSION_BUFFER, .Width = bytes, .Height = 1, .DepthOrArraySize = 1, .MipLevels = 1, .Format = DXGI_FORMAT_UNKNOWN, .SampleDesc = { 1, 0 }, .Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR, .Flags = flags };
    ID3D12Resource *res = NULL;
    return SUCCEEDED(ID3D12Device_CreateCommittedResource(g_dev, &hp, D3D12_HEAP_FLAG_NONE, &rd, init, NULL, &IID_ID3D12Resource, (void **)&res)) ? res : NULL;
}
static int init_root_sig(void) {
    D3D12_ROOT_PARAMETER params[16];
    for (UINT i = 0; i < 16; i++) params[i] = (D3D12_ROOT_PARAMETER){ .ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV, .Descriptor = { .ShaderRegister = i, .RegisterSpace = 0 }, .ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL };
    D3D12_ROOT_SIGNATURE_DESC rsd = { .NumParameters = 16, .pParameters = params }; ID3DBlob *blob = NULL, *err = NULL;
    if (FAILED(D3D12SerializeRootSignature(&rsd, D3D_ROOT_SIGNATURE_VERSION_1, &blob, &err))) { d3d_rel(err); return 0; }
    HRESULT hr = ID3D12Device_CreateRootSignature(g_dev, 0, ID3D10Blob_GetBufferPointer(blob), ID3D10Blob_GetBufferSize(blob), &IID_ID3D12RootSignature, (void **)&g_root_sig);
    d3d_rel(blob); d3d_rel(err); if (FAILED(hr)) return 0;
    D3D12_INDIRECT_ARGUMENT_DESC arg = { .Type = D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH };
    D3D12_COMMAND_SIGNATURE_DESC csd = { .ByteStride = 12, .NumArgumentDescs = 1, .pArgumentDescs = &arg };
    return SUCCEEDED(ID3D12Device_CreateCommandSignature(g_dev, &csd, NULL, &IID_ID3D12CommandSignature, (void **)&g_indirect_sig));
}
static int init_d3d12(void) {
    if (FAILED(CreateDXGIFactory1(&IID_IDXGIFactory4, (void **)&g_factory))) return 0;
    for (UINT i = 0; IDXGIFactory4_EnumAdapters1(g_factory, i, &g_adapter) != DXGI_ERROR_NOT_FOUND; i++) {
        DXGI_ADAPTER_DESC1 desc; IDXGIAdapter1_GetDesc1(g_adapter, &desc);
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) { IDXGIAdapter1_Release(g_adapter); g_adapter = NULL; continue; }
        if (SUCCEEDED(D3D12CreateDevice((IUnknown *)g_adapter, D3D_FEATURE_LEVEL_12_0, &IID_ID3D12Device, (void **)&g_dev))) break;
        IDXGIAdapter1_Release(g_adapter); g_adapter = NULL;
    }
    if (!g_dev) return 0;
    D3D12_COMMAND_QUEUE_DESC qd = { .Type = D3D12_COMMAND_LIST_TYPE_COMPUTE };
    for (int i = 0; i < SLIME_GPU_MAX_QUEUES; i++) if (FAILED(ID3D12Device_CreateCommandQueue(g_dev, &qd, &IID_ID3D12CommandQueue, (void **)&g_queues[i]))) return 0;
    if (FAILED(ID3D12Device_CreateFence(g_dev, 0, D3D12_FENCE_FLAG_NONE, &IID_ID3D12Fence, (void **)&g_fence))) return 0;
    g_fence_event = CreateEvent(NULL, FALSE, FALSE, NULL);
    return g_fence_event != NULL && init_root_sig();
}
static void probe_d3d12(void) {
    DXGI_ADAPTER_DESC1 desc; memset(&desc, 0, sizeof(desc)); if (g_adapter) IDXGIAdapter1_GetDesc1(g_adapter, &desc);
    char name[256] = "D3D12 Adapter"; WideCharToMultiByte(CP_UTF8, 0, desc.Description, -1, name, (int)sizeof(name), NULL, NULL);
    SlimeGpuProbe p = {
        .backend = "d3d12", .device_name = name, .vendor = slime_gpu_vendor_name(desc.VendorId), .vendor_id = desc.VendorId, .device_id = desc.DeviceId,
        .architecture = "d3d12", .driver_version = "D3D12_FL12_0", .device_class = desc.DedicatedVideoMemory > (512ULL * 1024ULL * 1024ULL) ? "DISCRETE_GPU" : "INTEGRATED_GPU",
        .epoch = g_epoch, .max_buffer_bytes = (uint64_t)(desc.DedicatedVideoMemory ? desc.DedicatedVideoMemory : (256ULL << 20)),
        .max_workgroup_storage_bytes = 32768, .max_workgroup_x = 1024, .max_workgroup_y = 1024, .max_workgroup_z = 64, .max_queues = 0, .subgroup_size = 0, .features_json = "",
    };
    slime_gpu_print_probe_json(&p);
}
static int d3d_check_alive(void) {
    if (g_device_lost || ID3D12Device_GetDeviceRemovedReason(g_dev) != S_OK) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "D3D12 device removed; call RECOVER"); return 0; }
    return 1;
}
static int submit_cmd(uint32_t qidx, ID3D12CommandAllocator *alloc, ID3D12GraphicsCommandList *cmd, ID3D12Resource *tmp, int async_mode, uint64_t *out_fence, uint64_t *out_ns) {
    if (FAILED(ID3D12GraphicsCommandList_Close(cmd))) { d3d_rel(tmp); d3d_rel(cmd); d3d_rel(alloc); slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "cmd Close failed"); return 0; }
    ID3D12CommandList *lists[1] = { (ID3D12CommandList *)cmd }; ID3D12CommandQueue_ExecuteCommandLists(g_queues[qidx], 1, lists);
    int fslot; SLIME_GPU_FIND_FREE(g_fences, SLIME_GPU_MAX_FENCES, active, fslot);
    if (fslot < 0) for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) if (ID3D12Fence_GetCompletedValue(g_fence) >= g_fences[i].fence_id) { d3d_rel(g_fences[i].cmd); d3d_rel(g_fences[i].alloc); d3d_rel(g_fences[i].tmp); g_fences[i] = (D3DFence){0}; fslot = i; break; }
    if (fslot < 0) { d3d_rel(tmp); d3d_rel(cmd); d3d_rel(alloc); slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "D3D12 fence table full"); return 0; }
    uint64_t fid = g_next_fence++;
    if (FAILED(ID3D12CommandQueue_Signal(g_queues[qidx], g_fence, fid))) { d3d_rel(tmp); d3d_rel(cmd); d3d_rel(alloc); slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "Signal failed"); return 0; }
    g_fences[fslot] = (D3DFence){ 1, fid, alloc, cmd, tmp }; if (out_fence) *out_fence = fid; if (out_ns) *out_ns = 0;
    if (async_mode) { if (!g_rt_inproc) { printf("OK {\"fence\":%" PRIu64 "}\n", fid); fflush(stdout); } }
    else { if (!d3d_wait_val(fid)) { g_device_lost = 1; slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "fence wait failed"); return 0; } if (!g_rt_inproc) { printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":0}\n", fid); fflush(stdout); } }
    return 1;
}
static int open_cmd(ID3D12CommandAllocator **out_a, ID3D12GraphicsCommandList **out_c) {
    if (FAILED(ID3D12Device_CreateCommandAllocator(g_dev, D3D12_COMMAND_LIST_TYPE_COMPUTE, &IID_ID3D12CommandAllocator, (void **)out_a))) return 0;
    if (FAILED(ID3D12Device_CreateCommandList(g_dev, 0, D3D12_COMMAND_LIST_TYPE_COMPUTE, *out_a, NULL, &IID_ID3D12GraphicsCommandList, (void **)out_c))) { d3d_rel(*out_a); return 0; }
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
    if (len > 0) {
        void *ptr = NULL; D3D12_RANGE rng = { (SIZE_T)off, (SIZE_T)(off + len) };
        if (is_w) {
            if (FAILED(ID3D12Resource_Map(b->up, 0, NULL, &ptr)) || !ptr) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "D3D12 upload Map failed"); return; }
            memcpy((uint8_t *)ptr + off, wsrc, (size_t)len); ID3D12Resource_Unmap(b->up, 0, NULL);
        }
        ID3D12CommandAllocator *al = NULL; ID3D12GraphicsCommandList *cl = NULL;
        if (!open_cmd(&al, &cl)) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "open_cmd failed"); return; }
        d3d_barrier(cl, b, is_w ? D3D12_RESOURCE_STATE_COPY_DEST : D3D12_RESOURCE_STATE_COPY_SOURCE);
        if (is_w) ID3D12GraphicsCommandList_CopyBufferRegion(cl, b->gpu, off, b->up, off, len); else ID3D12GraphicsCommandList_CopyBufferRegion(cl, b->rb, off, b->gpu, off, len);
        d3d_barrier(cl, b, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        if (FAILED(ID3D12GraphicsCommandList_Close(cl))) { d3d_rel(cl); d3d_rel(al); slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "cmd Close failed"); return; }
        ID3D12CommandList *lists[1] = { (ID3D12CommandList *)cl }; ID3D12CommandQueue_ExecuteCommandLists(g_queues[0], 1, lists);
        uint64_t v = g_next_fence++; int ok = SUCCEEDED(ID3D12CommandQueue_Signal(g_queues[0], g_fence, v)) && d3d_wait_val(v);
        d3d_rel(cl); d3d_rel(al);
        if (!ok) { g_device_lost = 1; slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "D3D12 read/write fence failed"); return; }
        if (!is_w) {
            if (FAILED(ID3D12Resource_Map(b->rb, 0, &rng, &ptr)) || !ptr) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "D3D12 readback Map failed"); return; }
            memcpy(rdst, (const uint8_t *)ptr + off, (size_t)len); ID3D12Resource_Unmap(b->rb, 0, NULL);
        }
    }
}
static void do_compile(uint32_t id, uint32_t tx, uint32_t ty, uint32_t tz, const char *entry, const uint8_t *hlsl, uint32_t slen) {
    if (!d3d_check_alive()) return;
    if (!entry || !hlsl || !slen) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "short HLSL payload"); return; }
    ID3DBlob *code = NULL, *err = NULL; HRESULT hr = D3DCompile(hlsl, slen, "slime.hlsl", NULL, NULL, entry, "cs_5_0", D3DCOMPILE_IEEE_STRICTNESS, 0, &code, &err);
    if (FAILED(hr) || !code) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, err ? (const char *)ID3D10Blob_GetBufferPointer(err) : "D3DCompile failed"); d3d_rel(err); return; }
    d3d_rel(err);
    D3D12_COMPUTE_PIPELINE_STATE_DESC desc = { .pRootSignature = g_root_sig, .CS = { ID3D10Blob_GetBufferPointer(code), ID3D10Blob_GetBufferSize(code) } };
    ID3D12PipelineState *pso = NULL; hr = ID3D12Device_CreateComputePipelineState(g_dev, &desc, &IID_ID3D12PipelineState, (void **)&pso); d3d_rel(code);
    if (FAILED(hr) || !pso) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "CreateComputePipelineState failed"); return; }
    int slot; SLIME_GPU_FIND_FREE(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, slot);
    if (slot < 0) { d3d_rel(pso); slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "pipeline table full"); return; }
    g_pipes[slot] = (D3DPipe){ 1, id, tx, ty, tz, pso };
    if (!g_rt_inproc) { printf("OK {\"pipeline_id\":%u}\n", id); fflush(stdout); }
}
static void do_copy(uint32_t qidx, int async_mode, uint32_t dst_id, uint64_t dst_off, uint32_t src_id, uint64_t src_off, uint64_t len, const uint64_t *waits, uint32_t nwaits, uint64_t *out_fence, uint64_t *out_ns) {
    if (!d3d_check_alive()) return;
    if (g_inject_fault) { g_inject_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected D3D12 queue fault"); return; }
    if (qidx >= SLIME_GPU_MAX_QUEUES || nwaits > SLIME_GPU_MAX_DISPATCH_WAITS) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "invalid COPY queue or wait count"); return; }
    D3DBuf *src = find_buf(src_id), *dst = find_buf(dst_id);
    if (!src || !dst) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown COPY buffer id"); return; }
    if (src_off > src->bytes || len > src->bytes - src_off || dst_off > dst->bytes || len > dst->bytes - dst_off) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "COPY range out of bounds"); return; }
    for (uint32_t i = 0; i < nwaits; i++) if (!d3d_wait_val(waits[i])) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "wait failed"); return; }
    ID3D12CommandAllocator *al = NULL; ID3D12GraphicsCommandList *cl = NULL; ID3D12Resource *stage = NULL;
    if (!open_cmd(&al, &cl)) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "open_cmd failed"); return; }
    if (len > 0) {
        if (src_id == dst_id && src_off < dst_off + len && dst_off < src_off + len) {
            stage = create_buf_res(len, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST);
            if (!stage) { d3d_rel(cl); d3d_rel(al); slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "staging COPY alloc failed"); return; }
            d3d_barrier(cl, src, D3D12_RESOURCE_STATE_COPY_SOURCE); ID3D12GraphicsCommandList_CopyBufferRegion(cl, stage, 0, src->gpu, src_off, len);
            D3D12_RESOURCE_BARRIER sb = { .Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, .Transition = { .pResource = stage, .Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, .StateBefore = D3D12_RESOURCE_STATE_COPY_DEST, .StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE } };
            ID3D12GraphicsCommandList_ResourceBarrier(cl, 1, &sb); d3d_barrier(cl, dst, D3D12_RESOURCE_STATE_COPY_DEST);
            ID3D12GraphicsCommandList_CopyBufferRegion(cl, dst->gpu, dst_off, stage, 0, len); d3d_barrier(cl, dst, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        } else {
            d3d_barrier(cl, src, D3D12_RESOURCE_STATE_COPY_SOURCE); d3d_barrier(cl, dst, D3D12_RESOURCE_STATE_COPY_DEST);
            ID3D12GraphicsCommandList_CopyBufferRegion(cl, dst->gpu, dst_off, src->gpu, src_off, len);
            d3d_barrier(cl, src, D3D12_RESOURCE_STATE_UNORDERED_ACCESS); d3d_barrier(cl, dst, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        }
    }
    (void)submit_cmd(qidx, al, cl, stage, async_mode, out_fence, out_ns);
}
static void do_dispatch(const SlimeGpuDispatch *d, uint64_t *out_fence, uint64_t *out_ns) {
    D3DPipe *ps = find_pipe(d->pipe_id);
    if (!ps) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "unknown pipeline id"); return; }
    for (uint32_t i = 0; i < d->nwaits; i++) if (!d3d_wait_val(d->wait_fences[i])) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "wait failed"); return; }
    ID3D12CommandAllocator *al = NULL; ID3D12GraphicsCommandList *cl = NULL;
    if (!open_cmd(&al, &cl)) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "open_cmd failed"); return; }
    ID3D12GraphicsCommandList_SetPipelineState(cl, ps->pso); ID3D12GraphicsCommandList_SetComputeRootSignature(cl, g_root_sig);
    for (uint32_t i = 0; i < d->nbufs; i++) {
        D3DBuf *b = find_buf(d->buf_ids[i]);
        if (!b || d->buf_offs[i] > b->bytes) { d3d_rel(cl); d3d_rel(al); slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid buffer binding"); return; }
        d3d_barrier(cl, b, D3D12_RESOURCE_STATE_UNORDERED_ACCESS); ID3D12GraphicsCommandList_SetComputeRootUnorderedAccessView(cl, i, ID3D12Resource_GetGPUVirtualAddress(b->gpu) + d->buf_offs[i]);
    }
    if (d->indirect) {
        D3DBuf *ab = find_buf((uint32_t)d->g0);
        if (!ab || d->g1 > ab->bytes || ab->bytes - d->g1 < 12) { d3d_rel(cl); d3d_rel(al); slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid indirect args buffer"); return; }
        d3d_barrier(cl, ab, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT); ID3D12GraphicsCommandList_ExecuteIndirect(cl, g_indirect_sig, 1, ab->gpu, d->g1, NULL, 0);
    } else ID3D12GraphicsCommandList_Dispatch(cl, (UINT)d->g0, (UINT)d->g1, (UINT)d->g2);
    (void)submit_cmd(d->qidx, al, cl, NULL, d->async_mode, out_fence, out_ns);
}
#ifdef SLIME_GPU_LIB
SLIME_GPU_EXPORT int slime_gpu_inproc_init(char *probe, size_t pcap, char *err, size_t ecap) {
    slime_gpu_begin_inproc(err, ecap); g_rt_probe_buf = probe; g_rt_probe_cap = pcap; shutdown_d3d12();
    if (!init_d3d12()) { shutdown_d3d12(); slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no physical Direct3D 12 device available"); g_rt_probe_buf = NULL; return slime_gpu_end_inproc(); }
    probe_d3d12(); g_rt_probe_buf = NULL; g_rt_probe_cap = 0; return slime_gpu_end_inproc();
}
SLIME_GPU_EXPORT void slime_gpu_inproc_shutdown(void) { shutdown_d3d12(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_math_mode(const char *m, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); if (!m || strcmp(m, "default") != 0) slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "MATH_MODE override is unsupported on D3D12 runtime"); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_fault(const char *m, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); slime_gpu_apply_fault(m, &g_inject_fault, &g_device_lost); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_recover(uint64_t *ep, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); d3d_idle(); reset_resources(); g_device_lost = 0; g_inject_fault = 0; g_epoch++; if (ep) *ep = g_epoch; return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_alloc(uint32_t id, uint64_t b, uint32_t u, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_alloc(id, b, u); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_free(uint32_t id, char *err, size_t ecap) {
    slime_gpu_begin_inproc(err, ecap); if (d3d_check_alive()) { D3DBuf *b = find_buf(id); if (!b) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); else { d3d_idle(); d3d_rel(b->gpu); d3d_rel(b->up); d3d_rel(b->rb); *b = (D3DBuf){0}; } }
    return slime_gpu_end_inproc();
}
SLIME_GPU_EXPORT int slime_gpu_inproc_write(uint32_t id, uint64_t off, const uint8_t *src, uint64_t len, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_rw_buf(id, off, len, src, NULL, 1); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_read(uint32_t id, uint64_t off, uint8_t *dst, uint64_t len, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_rw_buf(id, off, len, NULL, dst, 0); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_compile(uint32_t pid, uint32_t tx, uint32_t ty, uint32_t tz, const char *en, const uint8_t *src, uint32_t slen, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_compile(pid, tx, ty, tz, en, src, slen); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_dispatch(const SlimeGpuInprocDispatch *in, uint64_t *fence, uint64_t *gpu_ns, char *err, size_t ecap) {
    slime_gpu_begin_inproc(err, ecap);
    if (d3d_check_alive()) { if (g_inject_fault) { g_inject_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected D3D12 queue fault"); } else { SlimeGpuDispatch d; if (slime_gpu_fill_dispatch(in, SLIME_GPU_MAX_QUEUES, 16, 0, &d)) do_dispatch(&d, fence, gpu_ns); } }
    return slime_gpu_end_inproc();
}
SLIME_GPU_EXPORT int slime_gpu_inproc_copy(uint32_t q, int a, uint32_t di, uint64_t doff, uint32_t si, uint64_t soff, uint64_t len, const uint64_t *w, uint32_t nw, uint64_t *f, uint64_t *ns, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_copy(q, a, di, doff, si, soff, len, w, nw, f, ns); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_poll(uint64_t f, int *done, uint64_t *ns, char *err, size_t ecap) {
    slime_gpu_begin_inproc(err, ecap); if (d3d_check_alive()) { D3DFence *fs = find_fence(f); if (!fs) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); else { if (done) *done = (ID3D12Fence_GetCompletedValue(g_fence) >= f); if (ns) *ns = 0; } }
    return slime_gpu_end_inproc();
}
SLIME_GPU_EXPORT int slime_gpu_inproc_wait(uint64_t f, uint64_t *ns, char *err, size_t ecap) {
    slime_gpu_begin_inproc(err, ecap); if (d3d_check_alive()) { D3DFence *fs = find_fence(f); if (!fs) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); else if (!d3d_wait_val(f)) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "fence wait failed"); else if (ns) *ns = 0; }
    return slime_gpu_end_inproc();
}
#else
int main(void) {
    if (!init_d3d12()) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no physical Direct3D 12 device available"); return 2; }
    char line[SLIME_GPU_CMD_LINE_CAP], cmd[64]; int rc;
    while ((rc = slime_gpu_read_cmd(line, sizeof(line), cmd)) != 0) {
        if (rc < 0) continue;
        if (strcmp(cmd, "QUIT") == 0) { shutdown_d3d12(); puts("OK bye"); fflush(stdout); return 0; }
        if (strcmp(cmd, "PROBE") == 0) { probe_d3d12(); continue; }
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
        if (strcmp(cmd, "COMPILE") == 0) { uint32_t id = 0, tx = 1, ty = 1, tz = 1, el = 0, sl = 0; if (sscanf(line, "%*s %u %u %u %u %u %u", &id, &tx, &ty, &tz, &el, &sl) != 6) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad COMPILE syntax"); else { char *en = slime_gpu_read_cstr(el); uint8_t *hl = slime_gpu_read_bytes(sl); do_compile(id, tx, ty, tz, en, hl, sl); free(en); free(hl); } continue; }
        if (strcmp(cmd, "COPY") == 0) { char *p = line + strlen(cmd); uint32_t q = (uint32_t)strtoul(p, &p, 10); int am = (int)strtol(p, &p, 10); uint32_t di = (uint32_t)strtoul(p, &p, 10); uint64_t dof = strtoull(p, &p, 10); uint32_t si = (uint32_t)strtoul(p, &p, 10); uint64_t sof = strtoull(p, &p, 10), len = strtoull(p, &p, 10); uint32_t nw = (uint32_t)strtoul(p, &p, 10); uint64_t wf[SLIME_GPU_MAX_DISPATCH_WAITS]; for (uint32_t i = 0; i < nw && i < SLIME_GPU_MAX_DISPATCH_WAITS; i++) wf[i] = strtoull(p, &p, 10); do_copy(q, am, di, dof, si, sof, len, wf, nw, NULL, NULL); continue; }
        if (strcmp(cmd, "DISPATCH") == 0) { if (g_inject_fault) { g_inject_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected D3D12 queue fault"); continue; } SlimeGpuDispatch d; if (slime_gpu_parse_dispatch(line + strlen(cmd), SLIME_GPU_MAX_QUEUES, 16, 0, &d)) do_dispatch(&d, NULL, NULL); continue; }
        if (strcmp(cmd, "POLL") == 0 || strcmp(cmd, "WAIT") == 0) {
            uint64_t f = 0; sscanf(line, "%*s %" SCNu64, &f); D3DFence *fs = find_fence(f);
            if (!fs) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); continue; }
            if (cmd[0] == 'P') { if (ID3D12Fence_GetCompletedValue(g_fence) >= f) printf("OK {\"done\":true,\"gpu_ns\":0}\n"); else puts("OK {\"done\":false}"); }
            else { if (!d3d_wait_val(f)) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "fence wait failed"); continue; } printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":0}\n", f); }
            fflush(stdout); continue;
        }
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "command unsupported on D3D12 runtime");
    }
    return 0;
}
#endif
#endif
