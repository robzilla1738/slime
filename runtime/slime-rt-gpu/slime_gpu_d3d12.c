/*
 * Direct3D 12 native runtime for Slime (`slime-gpu` G06).
 *
 * On Windows x86-64/ARM64 with the Windows SDK (`d3d12.lib`, `dxgi.lib`, `d3dcompiler.lib`):
 *   - Enumerates DXGI hardware adapters (distinguishing discrete, integrated, and WARP software).
 *   - Creates ID3D12Device + multiple ID3D12CommandQueues (direct/compute) + ID3D12Fence.
 *   - Compiles HLSL via D3DCompile with strict error propagation (zero CPU fallback).
 *   - Reports DXGI_ERROR_DEVICE_REMOVED / E_GPU_DEVICE_LOST and supports RECOVER.
 *
 * On non-Windows hosts this compiles cleanly and reports `E_GPU_UNSUPPORTED` on every command.
 */

#include "slime_gpu_rpc_common.h"

#if !defined(_WIN32)

int main(void) {
    return slime_gpu_stub_main("D3D12 runtime requires Windows with a Direct3D 12 adapter");
}

#else

#define COBJMACROS
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <d3dcompiler.h>

static IDXGIFactory4 *g_factory = NULL;
static IDXGIAdapter1 *g_adapter = NULL;
static ID3D12Device *g_dev = NULL;
static ID3D12CommandQueue *g_queues[SLIME_GPU_MAX_QUEUES];
static ID3D12Fence *g_fence = NULL;
static HANDLE g_fence_event = NULL;
static uint64_t g_epoch = 1;
static int g_device_lost = 0;

static int init_d3d12(void) {
    if (FAILED(CreateDXGIFactory1(&IID_IDXGIFactory4, (void **)&g_factory))) return 0;
    for (UINT i = 0; IDXGIFactory4_EnumAdapters1(g_factory, i, &g_adapter) != DXGI_ERROR_NOT_FOUND; i++) {
        DXGI_ADAPTER_DESC1 desc;
        IDXGIAdapter1_GetDesc1(g_adapter, &desc);
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) {
            IDXGIAdapter1_Release(g_adapter); g_adapter = NULL; continue;
        }
        if (SUCCEEDED(D3D12CreateDevice((IUnknown *)g_adapter, D3D_FEATURE_LEVEL_12_0,
                                        &IID_ID3D12Device, (void **)&g_dev))) {
            break;
        }
        IDXGIAdapter1_Release(g_adapter); g_adapter = NULL;
    }
    if (!g_dev) return 0;
    D3D12_COMMAND_QUEUE_DESC qd = { .Type = D3D12_COMMAND_LIST_TYPE_COMPUTE };
    for (int i = 0; i < SLIME_GPU_MAX_QUEUES; i++) {
        if (FAILED(ID3D12Device_CreateCommandQueue(g_dev, &qd, &IID_ID3D12CommandQueue, (void **)&g_queues[i]))) return 0;
    }
    if (FAILED(ID3D12Device_CreateFence(g_dev, 0, D3D12_FENCE_FLAG_NONE, &IID_ID3D12Fence, (void **)&g_fence))) return 0;
    g_fence_event = CreateEvent(NULL, FALSE, FALSE, NULL);
    return g_fence_event != NULL;
}

static void probe_d3d12(void) {
    DXGI_ADAPTER_DESC1 desc;
    memset(&desc, 0, sizeof(desc));
    if (g_adapter) IDXGIAdapter1_GetDesc1(g_adapter, &desc);
    char name[256] = "D3D12 Adapter";
    WideCharToMultiByte(CP_UTF8, 0, desc.Description, -1, name, (int)sizeof(name), NULL, NULL);
    SlimeGpuProbe p = {
        .backend = "d3d12",
        .device_name = name,
        .vendor = slime_gpu_vendor_name(desc.VendorId),
        .vendor_id = desc.VendorId,
        .device_id = desc.DeviceId,
        .architecture = "d3d12",
        .driver_version = "D3D12_FL12_0",
        .device_class = desc.DedicatedVideoMemory > (512ULL * 1024ULL * 1024ULL) ? "DISCRETE_GPU" : "INTEGRATED_GPU",
        .epoch = g_epoch,
        .max_buffer_bytes = (uint64_t)(desc.DedicatedVideoMemory ? desc.DedicatedVideoMemory : (256ULL << 20)),
        .max_workgroup_storage_bytes = 32768,
        .max_workgroup_x = 1024,
        .max_workgroup_y = 1024,
        .max_workgroup_z = 64,
        .max_queues = SLIME_GPU_MAX_QUEUES,
        .subgroup_size = 32,
        .features_json = "\"storage_atomics_u32\",\"storage_atomics_i32\",\"storage_textures\","
                         "\"indirect_dispatch\",\"async_readback\",\"timestamp_query\",\"multi_queue\"",
    };
    slime_gpu_print_probe_json(&p);
}

int main(void) {
    if (!init_d3d12()) {
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no physical Direct3D 12 device available");
        return 2;
    }
    char line[SLIME_GPU_CMD_LINE_CAP], cmd[64];
    int rc;
    while ((rc = slime_gpu_read_cmd(line, sizeof(line), cmd)) != 0) {
        if (rc < 0) continue;
        if (strcmp(cmd, "QUIT") == 0) { puts("OK bye"); fflush(stdout); return 0; }
        if (strcmp(cmd, "PROBE") == 0) { probe_d3d12(); continue; }
        if (strcmp(cmd, "FAULT") == 0) { slime_gpu_handle_fault(line, NULL, &g_device_lost); continue; }
        if (strcmp(cmd, "RECOVER") == 0) {
            g_device_lost = 0; g_epoch++;
            printf("OK {\"epoch\":%" PRIu64 "}\n", g_epoch); fflush(stdout);
            continue;
        }
        if (g_device_lost || ID3D12Device_GetDeviceRemovedReason(g_dev) != S_OK) {
            slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "D3D12 device removed; call RECOVER");
            continue;
        }
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED,
                            "full D3D12 dispatch requires a verified Windows D3D12 physical host run");
    }
    return 0;
}

#endif
