/*
 * Direct Vulkan 1.2+ native runtime for Slime (`slime-gpu` G06).
 * Consumes Slime-emitted direct SPIR-V words behind the shared `slime_gpu_rt.h` contract.
 * Distinguishes DISCRETE_GPU / INTEGRATED_GPU / VIRTUAL_GPU / CPU (Lavapipe) honestly.
 *
 * Build on Linux (with libvulkan-dev):
 *   cc -std=c11 -O2 -Wall -Wextra -Werror runtime/slime-rt-gpu/slime_gpu_vulkan.c -lvulkan -lm -o slime_gpu_vulkan
 */

#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "slime_gpu_rt.h"

#if defined(__has_include) && __has_include(<vulkan/vulkan.h>) && !defined(SLIME_GPU_NO_VULKAN)
#define SLIME_HAVE_VULKAN 1
#include <vulkan/vulkan.h>
#else
#define SLIME_HAVE_VULKAN 0
#endif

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

#if !SLIME_HAVE_VULKAN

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
                  "Vulkan SDK/headers not installed on this build host");
    }
    return 0;
}

#else

typedef struct {
    int alive;
    uint32_t id;
    uint64_t bytes;
    uint32_t usage;
    VkBuffer buf;
    VkDeviceMemory mem;
    void *mapped;
} VkBufSlot;

static int detect_spirv_bindings(const uint32_t *spv, size_t nwords, VkDescriptorType types[16], uint32_t *out_count) {
    /* Minimal SPIR-V scanner mapping each descriptor binding -> StorageBuffer or UniformBuffer. */
    for (uint32_t i = 0; i < 16; i++) types[i] = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
    uint32_t max_binding = 0;
    int saw_any = 0;
    if (nwords < 5) { *out_count = 0; return 1; }
    typedef struct { uint32_t id; uint32_t binding; int has_bind; int desc_set; uint32_t storage_class; } VarInfo;
    VarInfo vars[64];
    uint32_t nvars = 0;
    /* Pass 1: OpVariable (59) with storage class Uniform(2) or StorageBuffer(12). */
    size_t pos = 5;
    while (pos < nwords) {
        uint32_t wc = spv[pos] >> 16;
        uint32_t op = spv[pos] & 0xffffu;
        if (wc == 0 || pos + wc > nwords) break;
        if (op == 59u && wc >= 4u && nvars < 64) {
            uint32_t id = spv[pos + 2];
            uint32_t sc = spv[pos + 3];
            if (sc == 2u || sc == 12u) {
                vars[nvars++] = (VarInfo){ id, 0, 0, 0, sc };
            }
        }
        pos += wc;
    }
    /* Pass 2: OpDecorate (71) for Binding (33) and DescriptorSet (34). */
    pos = 5;
    while (pos < nwords) {
        uint32_t wc = spv[pos] >> 16;
        uint32_t op = spv[pos] & 0xffffu;
        if (wc == 0 || pos + wc > nwords) break;
        if (op == 71u && wc >= 4u) {
            uint32_t target = spv[pos + 1];
            uint32_t dec = spv[pos + 2];
            uint32_t val = spv[pos + 3];
            for (uint32_t v = 0; v < nvars; v++) {
                if (vars[v].id == target) {
                    if (dec == 33u) { vars[v].binding = val; vars[v].has_bind = 1; }
                    else if (dec == 34u) { vars[v].desc_set = (int)val; }
                }
            }
        }
        pos += wc;
    }
    for (uint32_t v = 0; v < nvars; v++) {
        if (vars[v].has_bind && vars[v].desc_set == 0) {
            if (vars[v].binding >= 16) return 0;
            types[vars[v].binding] = (vars[v].storage_class == 2u)
                ? VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER
                : VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
            if (!saw_any || vars[v].binding + 1 > max_binding) max_binding = vars[v].binding + 1;
            saw_any = 1;
        }
    }
    *out_count = saw_any ? max_binding : 0u;
    return 1;
}

typedef struct {
    int alive;
    uint32_t id;
    uint32_t tx, ty, tz;
    uint32_t num_bindings;
    VkDescriptorType binding_types[16];
    char entry[128];
    VkShaderModule module;
    VkDescriptorSetLayout dsl;
    VkPipelineLayout layout;
    VkPipeline pipeline;
} VkPipeSlot;

typedef struct {
    int active;
    uint64_t fence_id;
    VkFence fence;
    VkCommandBuffer cmd;
    VkDescriptorSet dset;
    VkQueryPool qpool;
    int has_timestamps;
    uint64_t gpu_ns;
    int completed;
} VkFenceSlot;

static VkInstance g_inst = VK_NULL_HANDLE;
static VkPhysicalDevice g_phys = VK_NULL_HANDLE;
static VkPhysicalDeviceProperties g_props;
static VkDevice g_dev = VK_NULL_HANDLE;
static uint32_t g_qfamily = 0;
static VkQueue g_queues[SLIME_GPU_MAX_QUEUES];
static uint32_t g_num_queues = 1;
static VkCommandPool g_pool = VK_NULL_HANDLE;
static VkDescriptorPool g_dpool = VK_NULL_HANDLE;
static int g_has_f16 = 0;
static int g_has_subgroups = 0;
static int g_has_subgroup_arith = 0;
static int g_has_subgroup_ballot = 0;
static int g_has_subgroup_shuffle = 0;
static uint32_t g_subgroup_size = 0;
static float g_timestamp_period = 0.0f;
static int g_has_timestamps = 0;
static uint64_t g_next_fence = 1;
static uint64_t g_epoch = 1;
static int g_device_lost = 0;
static int g_inject_fault = 0;

static VkBufSlot g_bufs[SLIME_GPU_MAX_BUFFERS];
static VkPipeSlot g_pipes[SLIME_GPU_MAX_PIPELINES];
static VkFenceSlot g_fences[SLIME_GPU_MAX_FENCES];

static const char *vk_device_class(VkPhysicalDeviceType t) {
    switch (t) {
        case VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU: return "DISCRETE_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU: return "INTEGRATED_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU: return "VIRTUAL_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_CPU: return "CPU";
        default: return "UNKNOWN";
    }
}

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
        else putchar(*p);
    }
}

static uint32_t find_mem_type(uint32_t bits, VkMemoryPropertyFlags want) {
    VkPhysicalDeviceMemoryProperties mp;
    vkGetPhysicalDeviceMemoryProperties(g_phys, &mp);
    for (uint32_t i = 0; i < mp.memoryTypeCount; i++) {
        if ((bits & (1u << i)) && (mp.memoryTypes[i].propertyFlags & want) == want) {
            return i;
        }
    }
    return UINT32_MAX;
}

static VkBufSlot *find_buf(uint32_t id) {
    for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) {
        if (g_bufs[i].alive && g_bufs[i].id == id) return &g_bufs[i];
    }
    return NULL;
}

static VkPipeSlot *find_pipe(uint32_t id) {
    for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) {
        if (g_pipes[i].alive && g_pipes[i].id == id) return &g_pipes[i];
    }
    return NULL;
}

static VkFenceSlot *find_fence(uint64_t f) {
    for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) {
        if (g_fences[i].active && g_fences[i].fence_id == f) return &g_fences[i];
    }
    return NULL;
}

static void destroy_all_resources(void) {
    if (!g_dev) return;
    vkDeviceWaitIdle(g_dev);
    for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) {
        if (g_fences[i].active) {
            if (g_fences[i].qpool) vkDestroyQueryPool(g_dev, g_fences[i].qpool, NULL);
            if (g_fences[i].fence) vkDestroyFence(g_dev, g_fences[i].fence, NULL);
            if (g_fences[i].cmd) vkFreeCommandBuffers(g_dev, g_pool, 1, &g_fences[i].cmd);
            g_fences[i].active = 0;
        }
    }
    for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) {
        if (g_pipes[i].alive) {
            vkDestroyPipeline(g_dev, g_pipes[i].pipeline, NULL);
            vkDestroyPipelineLayout(g_dev, g_pipes[i].layout, NULL);
            vkDestroyDescriptorSetLayout(g_dev, g_pipes[i].dsl, NULL);
            vkDestroyShaderModule(g_dev, g_pipes[i].module, NULL);
            g_pipes[i].alive = 0;
        }
    }
    for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) {
        if (g_bufs[i].alive) {
            if (g_bufs[i].mapped) vkUnmapMemory(g_dev, g_bufs[i].mem);
            vkDestroyBuffer(g_dev, g_bufs[i].buf, NULL);
            vkFreeMemory(g_dev, g_bufs[i].mem, NULL);
            g_bufs[i].alive = 0;
        }
    }
    if (g_dpool) vkResetDescriptorPool(g_dev, g_dpool, 0);
}

static int init_vulkan(void) {
    VkApplicationInfo app = {
        .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "slime-rt-gpu",
        .apiVersion = VK_API_VERSION_1_3,
    };
    VkInstanceCreateInfo ici = {
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &app,
    };
    if (vkCreateInstance(&ici, NULL, &g_inst) != VK_SUCCESS) return 0;

    uint32_t count = 0;
    vkEnumeratePhysicalDevices(g_inst, &count, NULL);
    if (count == 0) return 0;
    VkPhysicalDevice *devs = (VkPhysicalDevice *)calloc(count, sizeof(VkPhysicalDevice));
    if (!devs) return 0;
    vkEnumeratePhysicalDevices(g_inst, &count, devs);
    /* Prefer discrete GPU, then integrated GPU, then CPU software ICD. */
    g_phys = devs[0];
    int best_rank = -1;
    for (uint32_t i = 0; i < count; i++) {
        VkPhysicalDeviceProperties p;
        vkGetPhysicalDeviceProperties(devs[i], &p);
        int rank = (p.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU) ? 3
                 : (p.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU) ? 2
                 : (p.deviceType == VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU) ? 1 : 0;
        if (rank > best_rank) { best_rank = rank; g_phys = devs[i]; }
    }
    free(devs);

    vkGetPhysicalDeviceProperties(g_phys, &g_props);
    g_timestamp_period = g_props.limits.timestampPeriod;
    g_has_timestamps = g_props.limits.timestampComputeAndGraphics && g_timestamp_period > 0.0f;

    VkPhysicalDeviceSubgroupProperties sg = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SUBGROUP_PROPERTIES };
    VkPhysicalDeviceProperties2 props2 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &sg };
    vkGetPhysicalDeviceProperties2(g_phys, &props2);
    g_subgroup_size = sg.subgroupSize;
    g_has_subgroups = (sg.supportedOperations & VK_SUBGROUP_FEATURE_BASIC_BIT) != 0;
    g_has_subgroup_arith = (sg.supportedOperations & VK_SUBGROUP_FEATURE_ARITHMETIC_BIT) != 0;
    g_has_subgroup_ballot = (sg.supportedOperations & VK_SUBGROUP_FEATURE_BALLOT_BIT) != 0;
    g_has_subgroup_shuffle = (sg.supportedOperations & VK_SUBGROUP_FEATURE_SHUFFLE_BIT) != 0;

    VkPhysicalDeviceVulkan12Features f12 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES };
    VkPhysicalDeviceFeatures2 f2 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &f12 };
    vkGetPhysicalDeviceFeatures2(g_phys, &f2);
    g_has_f16 = f12.shaderFloat16 ? 1 : 0;

    uint32_t qcount = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(g_phys, &qcount, NULL);
    VkQueueFamilyProperties *qprops = (VkQueueFamilyProperties *)calloc(qcount, sizeof(VkQueueFamilyProperties));
    if (!qprops) return 0;
    vkGetPhysicalDeviceQueueFamilyProperties(g_phys, &qcount, qprops);
    int found = 0;
    for (uint32_t i = 0; i < qcount; i++) {
        if (qprops[i].queueFlags & VK_QUEUE_COMPUTE_BIT) {
            g_qfamily = i;
            g_num_queues = qprops[i].queueCount < SLIME_GPU_MAX_QUEUES ? qprops[i].queueCount : SLIME_GPU_MAX_QUEUES;
            found = 1;
            break;
        }
    }
    free(qprops);
    if (!found) return 0;

    float prios[SLIME_GPU_MAX_QUEUES] = {1.0f, 1.0f, 1.0f, 1.0f};
    VkDeviceQueueCreateInfo qci = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = g_qfamily,
        .queueCount = g_num_queues,
        .pQueuePriorities = prios,
    };
    VkPhysicalDeviceVulkan12Features enable_f12 = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
        .shaderFloat16 = g_has_f16 ? VK_TRUE : VK_FALSE,
    };
    VkDeviceCreateInfo dci = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .pNext = g_has_f16 ? &enable_f12 : NULL,
        .queueCreateInfoCount = 1,
        .pQueueCreateInfos = &qci,
    };
    if (vkCreateDevice(g_phys, &dci, NULL, &g_dev) != VK_SUCCESS) return 0;
    for (uint32_t i = 0; i < g_num_queues; i++) {
        vkGetDeviceQueue(g_dev, g_qfamily, i, &g_queues[i]);
    }
    VkCommandPoolCreateInfo pci = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
        .queueFamilyIndex = g_qfamily,
    };
    if (vkCreateCommandPool(g_dev, &pci, NULL, &g_pool) != VK_SUCCESS) return 0;

    VkDescriptorPoolSize dps[] = {
        { VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 2048 },
        { VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, 512 },
    };
    VkDescriptorPoolCreateInfo dpci = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        .flags = VK_DESCRIPTOR_POOL_CREATE_FREE_DESCRIPTOR_SET_BIT,
        .maxSets = 1024,
        .poolSizeCount = 2,
        .pPoolSizes = dps,
    };
    if (vkCreateDescriptorPool(g_dev, &dpci, NULL, &g_dpool) != VK_SUCCESS) return 0;
    return 1;
}

static void handle_probe(void) {
    char driver_ver[64];
    snprintf(driver_ver, sizeof(driver_ver), "Vulkan %u.%u.%u",
             VK_API_VERSION_MAJOR(g_props.apiVersion),
             VK_API_VERSION_MINOR(g_props.apiVersion),
             VK_API_VERSION_PATCH(g_props.apiVersion));
    const char *vendor = g_props.vendorID == 0x10de ? "NVIDIA"
                       : g_props.vendorID == 0x1002 ? "AMD"
                       : g_props.vendorID == 0x8086 ? "Intel"
                       : g_props.vendorID == 0x106b ? "Apple"
                       : g_props.vendorID == 0x10005 ? "Mesa"
                       : "Unknown";
    fputs("OK {\"backend\":\"vulkan\",\"device_name\":\"", stdout);
    json_escape_print(g_props.deviceName);
    printf("\",\"vendor\":\"%s\",\"vendor_id\":%u,\"device_id\":%u,"
           "\"architecture\":\"vulkan\",\"driver_version\":\"%s\",\"device_class\":\"%s\","
           "\"epoch\":%" PRIu64 ","
           "\"max_buffer_bytes\":%" PRIu64 ",\"max_workgroup_storage_bytes\":%u,"
           "\"max_workgroup_x\":%u,\"max_workgroup_y\":%u,\"max_workgroup_z\":%u,"
           "\"max_queues\":%u,\"subgroup_size\":%u,"
           "\"features\":[\"storage_atomics_u32\",\"storage_atomics_i32\","
           "\"indirect_dispatch\",\"async_readback\"%s%s%s%s%s%s%s]}\n",
           vendor, g_props.vendorID, g_props.deviceID, driver_ver,
           vk_device_class(g_props.deviceType), g_epoch,
           (uint64_t)g_props.limits.maxStorageBufferRange,
           g_props.limits.maxComputeSharedMemorySize,
           g_props.limits.maxComputeWorkGroupSize[0],
           g_props.limits.maxComputeWorkGroupSize[1],
           g_props.limits.maxComputeWorkGroupSize[2],
           g_num_queues, g_subgroup_size,
           g_has_timestamps ? ",\"timestamp_query\"" : "",
           g_has_subgroups ? ",\"subgroups\"" : "",
           g_has_subgroup_arith ? ",\"subgroup_arithmetic\"" : "",
           g_has_subgroup_ballot ? ",\"subgroup_ballot\"" : "",
           g_has_subgroup_shuffle ? ",\"subgroup_shuffle\"" : "",
           g_has_f16 ? ",\"half_float\"" : "",
           g_num_queues > 1 ? ",\"multi_queue\"" : "");
    fflush(stdout);
}

static uint64_t read_qpool_ns(VkFenceSlot *fs) {
    if (!fs->has_timestamps || !fs->qpool) return 0;
    uint64_t ts[2] = {0, 0};
    if (vkGetQueryPoolResults(g_dev, fs->qpool, 0, 2, sizeof(ts), ts, sizeof(uint64_t),
                              VK_QUERY_RESULT_64_BIT) == VK_SUCCESS && ts[1] >= ts[0]) {
        return (uint64_t)((double)(ts[1] - ts[0]) * (double)g_timestamp_period);
    }
    return 0;
}

int main(void) {
    if (!init_vulkan()) {
        reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no Vulkan 1.2 compute device available");
        return 2;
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
        char cmd[64] = {0};
        if (sscanf(line, "%63s", cmd) != 1) continue;
        if (strcmp(cmd, "QUIT") == 0) {
            destroy_all_resources();
            vkDestroyDescriptorPool(g_dev, g_dpool, NULL);
            vkDestroyCommandPool(g_dev, g_pool, NULL);
            vkDestroyDevice(g_dev, NULL);
            vkDestroyInstance(g_inst, NULL);
            puts("OK bye");
            fflush(stdout);
            return 0;
        }
        if (strcmp(cmd, "PROBE") == 0) { handle_probe(); continue; }
        if (strcmp(cmd, "FAULT") == 0) {
            char mode[64] = {0};
            sscanf(line, "%*s %63s", mode);
            if (strcmp(mode, "queue_fault") == 0) g_inject_fault = 1;
            else if (strcmp(mode, "device_lost") == 0) g_device_lost = 1;
            else if (strcmp(mode, "clear") == 0) { g_inject_fault = 0; g_device_lost = 0; }
            puts("OK fault_updated");
            fflush(stdout);
            continue;
        }
        if (strcmp(cmd, "RECOVER") == 0) {
            destroy_all_resources();
            g_device_lost = 0;
            g_inject_fault = 0;
            g_epoch++;
            printf("OK {\"epoch\":%" PRIu64 "}\n", g_epoch);
            fflush(stdout);
            continue;
        }
        if (g_device_lost) {
            reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER");
            continue;
        }
        if (strcmp(cmd, "ALLOC") == 0) {
            uint32_t id = 0, usage = 0;
            uint64_t bytes = 0;
            if (sscanf(line, "%*s %u %" SCNu64 " %u", &id, &bytes, &usage) != 3) {
                reply_err(SLIME_GPU_ERR_SHADER, "bad ALLOC syntax"); continue;
            }
            if (bytes == 0) bytes = 4;
            int slot = -1;
            for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) if (!g_bufs[i].alive) { slot = i; break; }
            if (slot < 0) { reply_err(SLIME_GPU_ERR_OOM, "buffer table full"); continue; }
            VkBufferCreateInfo bi = {
                .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
                .size = bytes,
                .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
                       | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT | VK_BUFFER_USAGE_TRANSFER_SRC_BIT
                       | VK_BUFFER_USAGE_TRANSFER_DST_BIT,
                .sharingMode = VK_SHARING_MODE_EXCLUSIVE,
            };
            VkBuffer buf = VK_NULL_HANDLE;
            if (vkCreateBuffer(g_dev, &bi, NULL, &buf) != VK_SUCCESS) {
                reply_err(SLIME_GPU_ERR_OOM, "vkCreateBuffer failed"); continue;
            }
            VkMemoryRequirements req;
            vkGetBufferMemoryRequirements(g_dev, buf, &req);
            uint32_t mt = find_mem_type(req.memoryTypeBits,
                                        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
            if (mt == UINT32_MAX) {
                vkDestroyBuffer(g_dev, buf, NULL);
                reply_err(SLIME_GPU_ERR_OOM, "no host-visible coherent memory"); continue;
            }
            VkMemoryAllocateInfo ai = {
                .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                .allocationSize = req.size,
                .memoryTypeIndex = mt,
            };
            VkDeviceMemory mem = VK_NULL_HANDLE;
            if (vkAllocateMemory(g_dev, &ai, NULL, &mem) != VK_SUCCESS) {
                vkDestroyBuffer(g_dev, buf, NULL);
                reply_err(SLIME_GPU_ERR_OOM, "vkAllocateMemory failed"); continue;
            }
            if (vkBindBufferMemory(g_dev, buf, mem, 0) != VK_SUCCESS) {
                vkDestroyBuffer(g_dev, buf, NULL);
                vkFreeMemory(g_dev, mem, NULL);
                reply_err(SLIME_GPU_ERR_OOM, "vkBindBufferMemory failed"); continue;
            }
            void *mapped = NULL;
            if (vkMapMemory(g_dev, mem, 0, bytes, 0, &mapped) != VK_SUCCESS || !mapped) {
                vkDestroyBuffer(g_dev, buf, NULL);
                vkFreeMemory(g_dev, mem, NULL);
                reply_err(SLIME_GPU_ERR_OOM, "vkMapMemory failed"); continue;
            }
            memset(mapped, 0, (size_t)bytes);
            g_bufs[slot] = (VkBufSlot){1, id, bytes, usage, buf, mem, mapped};
            printf("OK {\"allocated\":%" PRIu64 "}\n", bytes);
            fflush(stdout);
            continue;
        }
        if (strcmp(cmd, "FREE") == 0) {
            uint32_t id = 0;
            sscanf(line, "%*s %u", &id);
            VkBufSlot *b = find_buf(id);
            if (!b) { reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); continue; }
            vkDeviceWaitIdle(g_dev);
            if (b->mapped) vkUnmapMemory(g_dev, b->mem);
            vkDestroyBuffer(g_dev, b->buf, NULL);
            vkFreeMemory(g_dev, b->mem, NULL);
            b->alive = 0;
            puts("OK freed");
            fflush(stdout);
            continue;
        }
        if (strcmp(cmd, "WRITE") == 0) {
            uint32_t id = 0; uint64_t off = 0, len = 0;
            if (sscanf(line, "%*s %u %" SCNu64 " %" SCNu64, &id, &off, &len) != 3) {
                reply_err(SLIME_GPU_ERR_SHADER, "bad WRITE syntax"); continue;
            }
            uint8_t *tmp = len ? (uint8_t *)malloc((size_t)len) : NULL;
            if (len && (!tmp || !read_exact(tmp, (size_t)len))) {
                free(tmp); reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "short WRITE payload"); continue;
            }
            VkBufSlot *b = find_buf(id);
            if (!b || off > b->bytes || len > b->bytes - off) {
                free(tmp); reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid WRITE buffer/range"); continue;
            }
            if (len) memcpy((uint8_t *)b->mapped + off, tmp, (size_t)len);
            free(tmp);
            puts("OK written");
            fflush(stdout);
            continue;
        }
        if (strcmp(cmd, "READ") == 0) {
            uint32_t id = 0; uint64_t off = 0, len = 0;
            if (sscanf(line, "%*s %u %" SCNu64 " %" SCNu64, &id, &off, &len) != 3) {
                reply_err(SLIME_GPU_ERR_SHADER, "bad READ syntax"); continue;
            }
            VkBufSlot *b = find_buf(id);
            if (!b || off > b->bytes || len > b->bytes - off) {
                reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid READ buffer/range"); continue;
            }
            printf("OK %" PRIu64 "\n", len);
            if (len) fwrite((const uint8_t *)b->mapped + off, 1, (size_t)len, stdout);
            fflush(stdout);
            continue;
        }
        if (strcmp(cmd, "COMPILE") == 0) {
            uint32_t id = 0, tx = 1, ty = 1, tz = 1, elen = 0, slen = 0;
            if (sscanf(line, "%*s %u %u %u %u %u %u", &id, &tx, &ty, &tz, &elen, &slen) != 6 || (slen % 4) != 0) {
                reply_err(SLIME_GPU_ERR_SHADER, "bad COMPILE syntax (expected SPIR-V binary)"); continue;
            }
            char *entry = (char *)calloc(1, (size_t)elen + 1);
            uint32_t *spv = (uint32_t *)malloc((size_t)slen);
            if (!entry || !spv || !read_exact(entry, elen) || !read_exact(spv, slen)) {
                free(entry); free(spv); reply_err(SLIME_GPU_ERR_SHADER, "short COMPILE payload"); continue;
            }
            VkDescriptorType btypes[16];
            uint32_t nb = 0;
            if (!detect_spirv_bindings(spv, (size_t)(slen / 4u), btypes, &nb)) {
                free(spv); free(entry);
                reply_err(SLIME_GPU_ERR_UNSUPPORTED, "SPIR-V binding slot exceeds Vulkan runtime limit (16)");
                continue;
            }
            VkShaderModuleCreateInfo smci = {
                .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
                .codeSize = slen,
                .pCode = spv,
            };
            VkShaderModule mod = VK_NULL_HANDLE;
            VkResult vr = vkCreateShaderModule(g_dev, &smci, NULL, &mod);
            free(spv);
            if (vr != VK_SUCCESS) {
                free(entry); reply_err(SLIME_GPU_ERR_SHADER, "vkCreateShaderModule rejected SPIR-V"); continue;
            }
            VkDescriptorSetLayoutBinding dslb[16];
            for (uint32_t i = 0; i < nb; i++) {
                dslb[i] = (VkDescriptorSetLayoutBinding){
                    .binding = i,
                    .descriptorType = btypes[i],
                    .descriptorCount = 1,
                    .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT,
                };
            }
            VkDescriptorSetLayoutCreateInfo dslci = {
                .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                .bindingCount = nb,
                .pBindings = dslb,
            };
            VkDescriptorSetLayout dsl = VK_NULL_HANDLE;
            VkPipelineLayout layout = VK_NULL_HANDLE;
            VkPipeline pipe = VK_NULL_HANDLE;
            if (vkCreateDescriptorSetLayout(g_dev, &dslci, NULL, &dsl) != VK_SUCCESS) {
                vkDestroyShaderModule(g_dev, mod, NULL); free(entry);
                reply_err(SLIME_GPU_ERR_SHADER, "vkCreateDescriptorSetLayout failed"); continue;
            }
            VkPipelineLayoutCreateInfo plci = {
                .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
                .setLayoutCount = 1,
                .pSetLayouts = &dsl,
            };
            if (vkCreatePipelineLayout(g_dev, &plci, NULL, &layout) != VK_SUCCESS) {
                vkDestroyDescriptorSetLayout(g_dev, dsl, NULL);
                vkDestroyShaderModule(g_dev, mod, NULL); free(entry);
                reply_err(SLIME_GPU_ERR_SHADER, "vkCreatePipelineLayout failed"); continue;
            }
            VkComputePipelineCreateInfo cpci = {
                .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
                .stage = {
                    .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                    .stage = VK_SHADER_STAGE_COMPUTE_BIT,
                    .module = mod,
                    .pName = entry,
                },
                .layout = layout,
            };
            if (vkCreateComputePipelines(g_dev, VK_NULL_HANDLE, 1, &cpci, NULL, &pipe) != VK_SUCCESS) {
                vkDestroyPipelineLayout(g_dev, layout, NULL);
                vkDestroyDescriptorSetLayout(g_dev, dsl, NULL);
                vkDestroyShaderModule(g_dev, mod, NULL); free(entry);
                reply_err(SLIME_GPU_ERR_SHADER, "vkCreateComputePipelines failed"); continue;
            }
            int slot = -1;
            for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) if (!g_pipes[i].alive) { slot = i; break; }
            if (slot < 0) {
                vkDestroyPipeline(g_dev, pipe, NULL);
                vkDestroyPipelineLayout(g_dev, layout, NULL);
                vkDestroyDescriptorSetLayout(g_dev, dsl, NULL);
                vkDestroyShaderModule(g_dev, mod, NULL); free(entry);
                reply_err(SLIME_GPU_ERR_OOM, "pipeline table full"); continue;
            }
            g_pipes[slot].alive = 1;
            g_pipes[slot].id = id;
            g_pipes[slot].tx = tx;
            g_pipes[slot].ty = ty;
            g_pipes[slot].tz = tz;
            g_pipes[slot].num_bindings = nb;
            memcpy(g_pipes[slot].binding_types, btypes, sizeof(btypes));
            memset(g_pipes[slot].entry, 0, sizeof(g_pipes[slot].entry));
            strncpy(g_pipes[slot].entry, entry, sizeof(g_pipes[slot].entry) - 1);
            g_pipes[slot].module = mod;
            g_pipes[slot].dsl = dsl;
            g_pipes[slot].layout = layout;
            g_pipes[slot].pipeline = pipe;
            free(entry);
            printf("OK {\"pipeline_id\":%u}\n", id);
            fflush(stdout);
            continue;
        }
        if (strcmp(cmd, "DISPATCH") == 0) {
            if (g_inject_fault) {
                g_inject_fault = 0;
                reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected Vulkan queue fault");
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
            if (ntexs > 0) {
                reply_err(SLIME_GPU_ERR_UNSUPPORTED, "storage textures are not supported on the Vulkan runtime");
                continue;
            }
            if (nbufs > 16) {
                reply_err(SLIME_GPU_ERR_UNSUPPORTED, "buffer binding count exceeds Vulkan runtime limit (16)");
                continue;
            }
            if (nwaits > 64) {
                reply_err(SLIME_GPU_ERR_UNSUPPORTED, "wait fence count exceeds Vulkan runtime limit (64)");
                continue;
            }
            if (qidx >= g_num_queues) {
                reply_err(SLIME_GPU_ERR_UNSUPPORTED, "queue index exceeds Vulkan queue count");
                continue;
            }
            VkPipeSlot *ps = find_pipe(pipe_id);
            if (!ps) { reply_err(SLIME_GPU_ERR_SHADER, "unknown pipeline id"); continue; }

            VkDescriptorSetAllocateInfo dsai = {
                .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
                .descriptorPool = g_dpool,
                .descriptorSetCount = 1,
                .pSetLayouts = &ps->dsl,
            };
            VkDescriptorSet dset = VK_NULL_HANDLE;
            if (vkAllocateDescriptorSets(g_dev, &dsai, &dset) != VK_SUCCESS) {
                reply_err(SLIME_GPU_ERR_OOM, "vkAllocateDescriptorSets failed"); continue;
            }
            VkDescriptorBufferInfo dbis[16];
            VkWriteDescriptorSet writes[16];
            uint32_t wcount = 0;
            int bad = 0;
            for (uint32_t i = 0; i < nbufs; i++) {
                uint32_t bid = (uint32_t)strtoul(p, &p, 10);
                if (*p == ':') p++;
                uint64_t off = strtoull(p, &p, 10);
                VkBufSlot *bs = find_buf(bid);
                if (!bs || off > bs->bytes) {
                    reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid buffer binding");
                    bad = 1; break;
                }
                if (off == bs->bytes) {
                    reply_err(SLIME_GPU_ERR_UNSUPPORTED, "zero-length Vulkan descriptor range at buffer end is unsupported");
                    bad = 1; break;
                }
                dbis[wcount] = (VkDescriptorBufferInfo){ bs->buf, off, bs->bytes - off };
                writes[wcount] = (VkWriteDescriptorSet){
                    .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                    .dstSet = dset,
                    .dstBinding = i,
                    .descriptorCount = 1,
                    .descriptorType = ps->binding_types[i],
                    .pBufferInfo = &dbis[wcount],
                };
                wcount++;
            }
            if (bad) { vkFreeDescriptorSets(g_dev, g_dpool, 1, &dset); continue; }
            if (wcount) vkUpdateDescriptorSets(g_dev, wcount, writes, 0, NULL);
            int wait_failed = 0;
            for (uint32_t i = 0; i < nwaits; i++) {
                uint64_t wf = strtoull(p, &p, 10);
                VkFenceSlot *fs = find_fence(wf);
                if (fs && !fs->completed) {
                    VkResult wr = vkWaitForFences(g_dev, 1, &fs->fence, VK_TRUE, UINT64_MAX);
                    if (wr != VK_SUCCESS) {
                        if (wr == VK_ERROR_DEVICE_LOST) g_device_lost = 1;
                        vkFreeDescriptorSets(g_dev, g_dpool, 1, &dset);
                        reply_err(wr == VK_ERROR_DEVICE_LOST ? SLIME_GPU_ERR_DEVICE_LOST : SLIME_GPU_ERR_QUEUE_FAULT,
                                  "vkWaitForFences failed on dependency fence");
                        wait_failed = 1;
                        break;
                    }
                    fs->gpu_ns = read_qpool_ns(fs);
                    fs->completed = 1;
                }
            }
            if (wait_failed) continue;

            VkCommandBufferAllocateInfo cbai = {
                .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                .commandPool = g_pool,
                .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                .commandBufferCount = 1,
            };
            VkCommandBuffer cmd = VK_NULL_HANDLE;
            if (vkAllocateCommandBuffers(g_dev, &cbai, &cmd) != VK_SUCCESS ||
                !cmd) {
                vkFreeDescriptorSets(g_dev, g_dpool, 1, &dset);
                reply_err(SLIME_GPU_ERR_OOM, "vkAllocateCommandBuffers failed"); continue;
            }
            VkCommandBufferBeginInfo cbbi = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
            if (vkBeginCommandBuffer(cmd, &cbbi) != VK_SUCCESS) {
                vkFreeCommandBuffers(g_dev, g_pool, 1, &cmd);
                vkFreeDescriptorSets(g_dev, g_dpool, 1, &dset);
                reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "vkBeginCommandBuffer failed"); continue;
            }
            VkQueryPool qp = VK_NULL_HANDLE;
            if (g_has_timestamps) {
                VkQueryPoolCreateInfo qpci = {
                    .sType = VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                    .queryType = VK_QUERY_TYPE_TIMESTAMP,
                    .queryCount = 2,
                };
                if (vkCreateQueryPool(g_dev, &qpci, NULL, &qp) == VK_SUCCESS) {
                    vkCmdResetQueryPool(cmd, qp, 0, 2);
                    vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, qp, 0);
                }
            }
            vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, ps->pipeline);
            vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, ps->layout, 0, 1, &dset, 0, NULL);
            if (indirect) {
                VkBufSlot *args = find_buf((uint32_t)g0);
                if (!args || g1 + 12 > args->bytes) {
                    vkEndCommandBuffer(cmd);
                    vkFreeCommandBuffers(g_dev, g_pool, 1, &cmd);
                    if (qp) vkDestroyQueryPool(g_dev, qp, NULL);
                    vkFreeDescriptorSets(g_dev, g_dpool, 1, &dset);
                    reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid indirect args buffer"); continue;
                }
                vkCmdDispatchIndirect(cmd, args->buf, g1);
            } else {
                vkCmdDispatch(cmd, (uint32_t)g0, (uint32_t)g1, (uint32_t)g2);
            }
            if (qp) vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, qp, 1);
            if (vkEndCommandBuffer(cmd) != VK_SUCCESS) {
                vkFreeCommandBuffers(g_dev, g_pool, 1, &cmd);
                if (qp) vkDestroyQueryPool(g_dev, qp, NULL);
                vkFreeDescriptorSets(g_dev, g_dpool, 1, &dset);
                reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "vkEndCommandBuffer failed"); continue;
            }

            int fslot = -1;
            for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) if (!g_fences[i].active) { fslot = i; break; }
            if (fslot < 0) {
                for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) {
                    if (g_fences[i].completed) {
                        if (g_fences[i].qpool) vkDestroyQueryPool(g_dev, g_fences[i].qpool, NULL);
                        if (g_fences[i].fence) vkDestroyFence(g_dev, g_fences[i].fence, NULL);
                        if (g_fences[i].cmd) vkFreeCommandBuffers(g_dev, g_pool, 1, &g_fences[i].cmd);
                        if (g_fences[i].dset) vkFreeDescriptorSets(g_dev, g_dpool, 1, &g_fences[i].dset);
                        g_fences[i].active = 0;
                        fslot = i;
                        break;
                    }
                }
            }
            if (fslot < 0) {
                vkFreeCommandBuffers(g_dev, g_pool, 1, &cmd);
                if (qp) vkDestroyQueryPool(g_dev, qp, NULL);
                vkFreeDescriptorSets(g_dev, g_dpool, 1, &dset);
                reply_err(SLIME_GPU_ERR_OOM, "Vulkan fence table full"); continue;
            }

            VkFence fence = VK_NULL_HANDLE;
            VkFenceCreateInfo fci = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
            if (vkCreateFence(g_dev, &fci, NULL, &fence) != VK_SUCCESS) {
                vkFreeCommandBuffers(g_dev, g_pool, 1, &cmd);
                if (qp) vkDestroyQueryPool(g_dev, qp, NULL);
                vkFreeDescriptorSets(g_dev, g_dpool, 1, &dset);
                reply_err(SLIME_GPU_ERR_OOM, "vkCreateFence failed"); continue;
            }
            VkSubmitInfo si = {
                .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
                .commandBufferCount = 1,
                .pCommandBuffers = &cmd,
            };
            VkResult sr = vkQueueSubmit(g_queues[qidx], 1, &si, fence);
            if (sr != VK_SUCCESS) {
                if (sr == VK_ERROR_DEVICE_LOST) g_device_lost = 1;
                vkDestroyFence(g_dev, fence, NULL);
                vkFreeCommandBuffers(g_dev, g_pool, 1, &cmd);
                if (qp) vkDestroyQueryPool(g_dev, qp, NULL);
                vkFreeDescriptorSets(g_dev, g_dpool, 1, &dset);
                reply_err(sr == VK_ERROR_DEVICE_LOST ? SLIME_GPU_ERR_DEVICE_LOST : SLIME_GPU_ERR_QUEUE_FAULT,
                          "vkQueueSubmit failed");
                continue;
            }
            uint64_t fid = g_next_fence++;
            g_fences[fslot] = (VkFenceSlot){1, fid, fence, cmd, dset, qp, qp != VK_NULL_HANDLE, 0, 0};
            if (async_mode) {
                printf("OK {\"fence\":%" PRIu64 "}\n", fid);
            } else {
                VkResult wr = vkWaitForFences(g_dev, 1, &fence, VK_TRUE, UINT64_MAX);
                if (wr != VK_SUCCESS) {
                    if (wr == VK_ERROR_DEVICE_LOST) g_device_lost = 1;
                    reply_err(wr == VK_ERROR_DEVICE_LOST ? SLIME_GPU_ERR_DEVICE_LOST : SLIME_GPU_ERR_QUEUE_FAULT,
                              "vkWaitForFences failed");
                    continue;
                }
                g_fences[fslot].gpu_ns = read_qpool_ns(&g_fences[fslot]);
                g_fences[fslot].completed = 1;
                printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", fid, g_fences[fslot].gpu_ns);
            }
            fflush(stdout);
            continue;
        }
        if (strcmp(cmd, "POLL") == 0) {
            uint64_t f = 0; sscanf(line, "%*s %" SCNu64, &f);
            VkFenceSlot *fs = find_fence(f);
            if (!fs) { reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); continue; }
            if (!fs->completed) {
                if (vkGetFenceStatus(g_dev, fs->fence) == VK_SUCCESS) {
                    fs->gpu_ns = read_qpool_ns(fs);
                    fs->completed = 1;
                }
            }
            if (fs->completed) printf("OK {\"done\":true,\"gpu_ns\":%" PRIu64 "}\n", fs->gpu_ns);
            else puts("OK {\"done\":false}");
            fflush(stdout);
            continue;
        }
        if (strcmp(cmd, "WAIT") == 0) {
            uint64_t f = 0; sscanf(line, "%*s %" SCNu64, &f);
            VkFenceSlot *fs = find_fence(f);
            if (!fs) { reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); continue; }
            if (!fs->completed) {
                VkResult wr = vkWaitForFences(g_dev, 1, &fs->fence, VK_TRUE, UINT64_MAX);
                if (wr != VK_SUCCESS) {
                    if (wr == VK_ERROR_DEVICE_LOST) g_device_lost = 1;
                    reply_err(wr == VK_ERROR_DEVICE_LOST ? SLIME_GPU_ERR_DEVICE_LOST : SLIME_GPU_ERR_QUEUE_FAULT,
                              "vkWaitForFences failed");
                    continue;
                }
                fs->gpu_ns = read_qpool_ns(fs);
                fs->completed = 1;
            }
            printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", f, fs->gpu_ns);
            fflush(stdout);
            continue;
        }
        reply_err(SLIME_GPU_ERR_UNSUPPORTED, "command unsupported on Vulkan runtime");
    }
    return 0;
}

#endif
