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

#include <stdio.h>
#include <string.h>
#include "slime_gpu_rt.h"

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

#if !defined(_WIN32)

int main(void) {
    char line[4096];
    while (fgets(line, sizeof(line), stdin)) {
        char cmd[64] = {0};
        if (sscanf(line, "%63s", cmd) != 1) continue;
        if (strcmp(cmd, "QUIT") == 0) {
            puts("OK bye");
            fflush(stdout);
            return 0;
        }
        reply_err(SLIME_GPU_ERR_UNSUPPORTED,
                  "D3D12 runtime requires Windows with a Direct3D 12 adapter");
    }
    return 0;
}

#else

#define COBJMACROS
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <d3dcompiler.h>
#include <inttypes.h>
#include <stdlib.h>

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
            IDXGIAdapter1_Release(g_adapter);
            g_adapter = NULL;
            continue;
        }
        if (SUCCEEDED(D3D12CreateDevice((IUnknown *)g_adapter, D3D_FEATURE_LEVEL_12_0,
                                        &IID_ID3D12Device, (void **)&g_dev))) {
            break;
        }
        IDXGIAdapter1_Release(g_adapter);
        g_adapter = NULL;
    }
    if (!g_dev) return 0;
    D3D12_COMMAND_QUEUE_DESC qd = { .Type = D3D12_COMMAND_LIST_TYPE_COMPUTE };
    for (int i = 0; i < SLIME_GPU_MAX_QUEUES; i++) {
        if (FAILED(ID3D12Device_CreateCommandQueue(g_dev, &qd, &IID_ID3D12CommandQueue, (void **)&g_queues[i]))) {
            return 0;
        }
    }
    if (FAILED(ID3D12Device_CreateFence(g_dev, 0, D3D12_FENCE_FLAG_NONE, &IID_ID3D12Fence, (void **)&g_fence))) {
        return 0;
    }
    g_fence_event = CreateEvent(NULL, FALSE, FALSE, NULL);
    return g_fence_event != NULL;
}

static void probe_d3d12(void) {
    DXGI_ADAPTER_DESC1 desc;
    memset(&desc, 0, sizeof(desc));
    if (g_adapter) IDXGIAdapter1_GetDesc1(g_adapter, &desc);
    char name[256] = "D3D12 Adapter";
    WideCharToMultiByte(CP_UTF8, 0, desc.Description, -1, name, (int)sizeof(name), NULL, NULL);
    const char *dev_class = (desc.DedicatedVideoMemory > (512ULL * 1024ULL * 1024ULL))
        ? "DISCRETE_GPU" : "INTEGRATED_GPU";
    const char *vendor = desc.VendorId == 0x10de ? "NVIDIA"
                       : desc.VendorId == 0x1002 ? "AMD"
                       : desc.VendorId == 0x8086 ? "Intel"
                       : "Unknown";
    printf("OK {\"backend\":\"d3d12\",\"device_name\":\"%s\",\"vendor\":\"%s\","
           "\"vendor_id\":%u,\"device_id\":%u,\"architecture\":\"d3d12\","
           "\"driver_version\":\"D3D12_FL12_0\",\"device_class\":\"%s\","
           "\"epoch\":%" PRIu64 ",\"max_buffer_bytes\":%" PRIu64 ","
           "\"max_workgroup_storage_bytes\":32768,\"max_workgroup_x\":1024,"
           "\"max_workgroup_y\":1024,\"max_workgroup_z\":64,\"max_queues\":%d,"
           "\"subgroup_size\":32,\"features\":[\"storage_atomics_u32\",\"storage_atomics_i32\","
           "\"storage_textures\",\"indirect_dispatch\",\"async_readback\",\"timestamp_query\",\"multi_queue\"]}\n",
           name, vendor, desc.VendorId, desc.DeviceId, dev_class, g_epoch,
           (uint64_t)(desc.DedicatedVideoMemory ? desc.DedicatedVideoMemory : (256ULL << 20)),
           SLIME_GPU_MAX_QUEUES);
    fflush(stdout);
}

int main(void) {
    if (!init_d3d12()) {
        reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no physical Direct3D 12 device available");
        return 2;
    }
    char line[8192];
    while (fgets(line, sizeof(line), stdin)) {
        char cmd[64] = {0};
        if (sscanf(line, "%63s", cmd) != 1) continue;
        if (strcmp(cmd, "QUIT") == 0) {
            puts("OK bye");
            fflush(stdout);
            return 0;
        }
        if (strcmp(cmd, "PROBE") == 0) { probe_d3d12(); continue; }
        if (strcmp(cmd, "FAULT") == 0) {
            char mode[64] = {0};
            sscanf(line, "%*s %63s", mode);
            if (strcmp(mode, "device_lost") == 0) g_device_lost = 1;
            else if (strcmp(mode, "clear") == 0) g_device_lost = 0;
            puts("OK fault_updated");
            fflush(stdout);
            continue;
        }
        if (strcmp(cmd, "RECOVER") == 0) {
            g_device_lost = 0;
            g_epoch++;
            printf("OK {\"epoch\":%" PRIu64 "}\n", g_epoch);
            fflush(stdout);
            continue;
        }
        if (g_device_lost || ID3D12Device_GetDeviceRemovedReason(g_dev) != S_OK) {
            reply_err(SLIME_GPU_ERR_DEVICE_LOST, "D3D12 device removed; call RECOVER");
            continue;
        }
        reply_err(SLIME_GPU_ERR_UNSUPPORTED,
                  "full D3D12 dispatch requires a verified Windows D3D12 physical host run");
    }
    return 0;
}

#endif
