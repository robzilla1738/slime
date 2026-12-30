/*
 * Direct Vulkan 1.2+ native runtime for Slime (`slime-gpu` G06).
 * Consumes Slime-emitted direct SPIR-V words behind the shared `slime_gpu_rt.h` contract.
 * Distinguishes DISCRETE_GPU / INTEGRATED_GPU / VIRTUAL_GPU / CPU (Lavapipe) honestly.
 *
 * Build on Linux (with libvulkan-dev):
 *   cc -std=c11 -O2 -Wall -Wextra -Werror runtime/slime-rt-gpu/slime_gpu_vulkan.c -lvulkan -lm -o slime_gpu_vulkan
 */

#include "slime_gpu_rpc_common.h"

#if defined(__has_include) && __has_include(<vulkan/vulkan.h>) && !defined(SLIME_GPU_NO_VULKAN)
#define SLIME_HAVE_VULKAN 1
#include <vulkan/vulkan.h>
#else
#define SLIME_HAVE_VULKAN 0
#endif

#if !SLIME_HAVE_VULKAN

int main(void) {
    return slime_gpu_stub_main("Vulkan SDK/headers not installed on this build host");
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
static int g_has_f16 = 0, g_has_subgroups = 0, g_has_subgroup_arith = 0;
static int g_has_subgroup_ballot = 0, g_has_subgroup_shuffle = 0, g_has_timestamps = 0;
static uint32_t g_subgroup_size = 0;
static float g_timestamp_period = 0.0f;
static uint64_t g_next_fence = 1, g_epoch = 1;
static int g_device_lost = 0, g_inject_fault = 0;

static VkBufSlot g_bufs[SLIME_GPU_MAX_BUFFERS];
static VkPipeSlot g_pipes[SLIME_GPU_MAX_PIPELINES];
static VkFenceSlot g_fences[SLIME_GPU_MAX_FENCES];

static int detect_spirv_bindings(const uint32_t *spv, size_t nwords, VkDescriptorType types[16], uint32_t *out_count) {
    for (uint32_t i = 0; i < 16; i++) types[i] = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
    if (nwords < 5) { *out_count = 0; return 1; }
    typedef struct { uint32_t id, binding, storage_class; int has_bind, desc_set; } VarInfo;
    VarInfo vars[64];
    uint32_t nvars = 0;
    /* Pass 1: OpVariable (59) with storage class Uniform(2) or StorageBuffer(12). */
    for (size_t pos = 5; pos < nwords; ) {
        uint32_t wc = spv[pos] >> 16, op = spv[pos] & 0xffffu;
        if (wc == 0 || pos + wc > nwords) break;
        if (op == 59u && wc >= 4u && nvars < 64 && (spv[pos + 3] == 2u || spv[pos + 3] == 12u)) {
            vars[nvars++] = (VarInfo){ spv[pos + 2], 0, spv[pos + 3], 0, 0 };
        }
        pos += wc;
    }
    /* Pass 2: OpDecorate (71) for Binding (33) and DescriptorSet (34). */
    for (size_t pos = 5; pos < nwords; ) {
        uint32_t wc = spv[pos] >> 16, op = spv[pos] & 0xffffu;
        if (wc == 0 || pos + wc > nwords) break;
        if (op == 71u && wc >= 4u) {
            uint32_t target = spv[pos + 1], dec = spv[pos + 2], val = spv[pos + 3];
            for (uint32_t v = 0; v < nvars; v++) {
                if (vars[v].id != target) continue;
                if (dec == 33u) { vars[v].binding = val; vars[v].has_bind = 1; }
                else if (dec == 34u) vars[v].desc_set = (int)val;
            }
        }
        pos += wc;
    }
    uint32_t max_binding = 0;
    for (uint32_t v = 0; v < nvars; v++) {
        if (!vars[v].has_bind || vars[v].desc_set != 0) continue;
        if (vars[v].binding >= 16) return 0;
        types[vars[v].binding] = (vars[v].storage_class == 2u)
            ? VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER : VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
        if (vars[v].binding + 1u > max_binding) max_binding = vars[v].binding + 1u;
    }
    *out_count = max_binding;
    return 1;
}

static const char *vk_device_class(VkPhysicalDeviceType t) {
    switch (t) {
        case VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU: return "DISCRETE_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU: return "INTEGRATED_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU: return "VIRTUAL_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_CPU: return "CPU";
        default: return "UNKNOWN";
    }
}

static uint32_t find_mem_type(uint32_t bits, VkMemoryPropertyFlags want) {
    VkPhysicalDeviceMemoryProperties mp;
    vkGetPhysicalDeviceMemoryProperties(g_phys, &mp);
    for (uint32_t i = 0; i < mp.memoryTypeCount; i++) {
        if ((bits & (1u << i)) && (mp.memoryTypes[i].propertyFlags & want) == want) return i;
    }
    return UINT32_MAX;
}

static VkBufSlot *find_buf(uint32_t id) { SLIME_GPU_FIND_ID(g_bufs, SLIME_GPU_MAX_BUFFERS, alive, id, id); }
static VkPipeSlot *find_pipe(uint32_t id) { SLIME_GPU_FIND_ID(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, id, id); }
static VkFenceSlot *find_fence(uint64_t f) { SLIME_GPU_FIND_ID(g_fences, SLIME_GPU_MAX_FENCES, active, fence_id, f); }

static void vk_destroy_buf_slot(VkBufSlot *b) {
    if (b->mapped) vkUnmapMemory(g_dev, b->mem);
    vkDestroyBuffer(g_dev, b->buf, NULL);
    vkFreeMemory(g_dev, b->mem, NULL);
    b->alive = 0;
}

static void vk_destroy_pipe_objs(VkPipeline pipe, VkPipelineLayout layout, VkDescriptorSetLayout dsl, VkShaderModule mod) {
    if (pipe) vkDestroyPipeline(g_dev, pipe, NULL);
    if (layout) vkDestroyPipelineLayout(g_dev, layout, NULL);
    if (dsl) vkDestroyDescriptorSetLayout(g_dev, dsl, NULL);
    if (mod) vkDestroyShaderModule(g_dev, mod, NULL);
}

static void vk_free_fence_slot(VkFenceSlot *fs, int free_dset) {
    if (fs->qpool) vkDestroyQueryPool(g_dev, fs->qpool, NULL);
    if (fs->fence) vkDestroyFence(g_dev, fs->fence, NULL);
    if (fs->cmd) vkFreeCommandBuffers(g_dev, g_pool, 1, &fs->cmd);
    if (free_dset && fs->dset) vkFreeDescriptorSets(g_dev, g_dpool, 1, &fs->dset);
    fs->active = 0;
}

static void vk_discard_cmd(VkFence fence, VkCommandBuffer cmd, VkQueryPool qp, VkDescriptorSet dset) {
    if (fence) vkDestroyFence(g_dev, fence, NULL);
    if (cmd) vkFreeCommandBuffers(g_dev, g_pool, 1, &cmd);
    if (qp) vkDestroyQueryPool(g_dev, qp, NULL);
    if (dset) vkFreeDescriptorSets(g_dev, g_dpool, 1, &dset);
}

static void destroy_all_resources(void) {
    if (!g_dev) return;
    vkDeviceWaitIdle(g_dev);
    for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) if (g_fences[i].active) vk_free_fence_slot(&g_fences[i], 0);
    for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) {
        if (g_pipes[i].alive) {
            vk_destroy_pipe_objs(g_pipes[i].pipeline, g_pipes[i].layout, g_pipes[i].dsl, g_pipes[i].module);
            g_pipes[i].alive = 0;
        }
    }
    for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) if (g_bufs[i].alive) vk_destroy_buf_slot(&g_bufs[i]);
    if (g_dpool) vkResetDescriptorPool(g_dev, g_dpool, 0);
}

static int init_vulkan(void) {
    VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "slime-rt-gpu", .apiVersion = VK_API_VERSION_1_3 };
    VkInstanceCreateInfo ici = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app };
    if (vkCreateInstance(&ici, NULL, &g_inst) != VK_SUCCESS) return 0;

    uint32_t count = 0;
    vkEnumeratePhysicalDevices(g_inst, &count, NULL);
    if (count == 0) return 0;
    VkPhysicalDevice *devs = (VkPhysicalDevice *)calloc(count, sizeof(VkPhysicalDevice));
    if (!devs) return 0;
    vkEnumeratePhysicalDevices(g_inst, &count, devs);
    /* Prefer discrete GPU, then integrated GPU, then virtual, then CPU software ICD. */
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
    VkDeviceQueueCreateInfo qci = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = g_qfamily, .queueCount = g_num_queues, .pQueuePriorities = prios };
    VkPhysicalDeviceVulkan12Features enable_f12 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, .shaderFloat16 = g_has_f16 ? VK_TRUE : VK_FALSE };
    VkDeviceCreateInfo dci = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = g_has_f16 ? &enable_f12 : NULL, .queueCreateInfoCount = 1, .pQueueCreateInfos = &qci };
    if (vkCreateDevice(g_phys, &dci, NULL, &g_dev) != VK_SUCCESS) return 0;
    for (uint32_t i = 0; i < g_num_queues; i++) vkGetDeviceQueue(g_dev, g_qfamily, i, &g_queues[i]);

    VkCommandPoolCreateInfo pci = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = g_qfamily };
    if (vkCreateCommandPool(g_dev, &pci, NULL, &g_pool) != VK_SUCCESS) return 0;
    VkDescriptorPoolSize dps[] = {
        { VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 2048 },
        { VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, 512 },
    };
    VkDescriptorPoolCreateInfo dpci = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .flags = VK_DESCRIPTOR_POOL_CREATE_FREE_DESCRIPTOR_SET_BIT, .maxSets = 1024, .poolSizeCount = 2, .pPoolSizes = dps };
    return vkCreateDescriptorPool(g_dev, &dpci, NULL, &g_dpool) == VK_SUCCESS;
}

static void handle_probe(void) {
    char driver_ver[64], features[256];
    snprintf(driver_ver, sizeof(driver_ver), "Vulkan %u.%u.%u",
             VK_API_VERSION_MAJOR(g_props.apiVersion),
             VK_API_VERSION_MINOR(g_props.apiVersion),
             VK_API_VERSION_PATCH(g_props.apiVersion));
    snprintf(features, sizeof(features),
             "\"storage_atomics_u32\",\"storage_atomics_i32\",\"indirect_dispatch\",\"async_readback\"%s%s%s%s%s%s%s",
             g_has_timestamps ? ",\"timestamp_query\"" : "",
             g_has_subgroups ? ",\"subgroups\"" : "",
             g_has_subgroup_arith ? ",\"subgroup_arithmetic\"" : "",
             g_has_subgroup_ballot ? ",\"subgroup_ballot\"" : "",
             g_has_subgroup_shuffle ? ",\"subgroup_shuffle\"" : "",
             g_has_f16 ? ",\"half_float\"" : "",
             g_num_queues > 1 ? ",\"multi_queue\"" : "");
    SlimeGpuProbe p = {
        .backend = "vulkan",
        .device_name = g_props.deviceName,
        .vendor = slime_gpu_vendor_name(g_props.vendorID),
        .vendor_id = g_props.vendorID,
        .device_id = g_props.deviceID,
        .architecture = "vulkan",
        .driver_version = driver_ver,
        .device_class = vk_device_class(g_props.deviceType),
        .epoch = g_epoch,
        .max_buffer_bytes = (uint64_t)g_props.limits.maxStorageBufferRange,
        .max_workgroup_storage_bytes = g_props.limits.maxComputeSharedMemorySize,
        .max_workgroup_x = g_props.limits.maxComputeWorkGroupSize[0],
        .max_workgroup_y = g_props.limits.maxComputeWorkGroupSize[1],
        .max_workgroup_z = g_props.limits.maxComputeWorkGroupSize[2],
        .max_queues = g_num_queues,
        .subgroup_size = g_subgroup_size,
        .features_json = features,
    };
    slime_gpu_print_probe_json(&p);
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

static int vk_complete_fence(VkFenceSlot *fs, const char *err_msg) {
    if (fs->completed) return 1;
    VkResult wr = vkWaitForFences(g_dev, 1, &fs->fence, VK_TRUE, UINT64_MAX);
    if (wr != VK_SUCCESS) {
        if (wr == VK_ERROR_DEVICE_LOST) g_device_lost = 1;
        slime_gpu_reply_err(wr == VK_ERROR_DEVICE_LOST ? SLIME_GPU_ERR_DEVICE_LOST : SLIME_GPU_ERR_QUEUE_FAULT,
                            err_msg);
        return 0;
    }
    fs->gpu_ns = read_qpool_ns(fs);
    fs->completed = 1;
    return 1;
}

static void handle_alloc(const char *line) {
    uint32_t id = 0, usage = 0;
    uint64_t bytes = 0;
    if (sscanf(line, "%*s %u %" SCNu64 " %u", &id, &bytes, &usage) != 3) {
        slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad ALLOC syntax"); return;
    }
    if (bytes == 0) bytes = 4;
    int slot;
    SLIME_GPU_FIND_FREE(g_bufs, SLIME_GPU_MAX_BUFFERS, alive, slot);
    if (slot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "buffer table full"); return; }

    VkBufferCreateInfo bi = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = bytes,
        .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
               | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT | VK_BUFFER_USAGE_TRANSFER_SRC_BIT
               | VK_BUFFER_USAGE_TRANSFER_DST_BIT,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE,
    };
    VkBuffer buf = VK_NULL_HANDLE;
    VkDeviceMemory mem = VK_NULL_HANDLE;
    const char *err = "vkCreateBuffer failed";
    if (vkCreateBuffer(g_dev, &bi, NULL, &buf) != VK_SUCCESS) goto fail;
    VkMemoryRequirements req;
    vkGetBufferMemoryRequirements(g_dev, buf, &req);
    uint32_t mt = find_mem_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    err = "no host-visible coherent memory";
    if (mt == UINT32_MAX) goto fail;
    VkMemoryAllocateInfo ai = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = req.size, .memoryTypeIndex = mt };
    err = "vkAllocateMemory failed";
    if (vkAllocateMemory(g_dev, &ai, NULL, &mem) != VK_SUCCESS) goto fail;
    err = "vkBindBufferMemory failed";
    if (vkBindBufferMemory(g_dev, buf, mem, 0) != VK_SUCCESS) goto fail;
    void *mapped = NULL;
    err = "vkMapMemory failed";
    if (vkMapMemory(g_dev, mem, 0, bytes, 0, &mapped) != VK_SUCCESS || !mapped) goto fail;
    memset(mapped, 0, (size_t)bytes);
    g_bufs[slot] = (VkBufSlot){1, id, bytes, usage, buf, mem, mapped};
    printf("OK {\"allocated\":%" PRIu64 "}\n", bytes);
    fflush(stdout);
    return;
fail:
    if (buf) vkDestroyBuffer(g_dev, buf, NULL);
    if (mem) vkFreeMemory(g_dev, mem, NULL);
    slime_gpu_reply_err(SLIME_GPU_ERR_OOM, err);
}

static void handle_compile(const char *line) {
    uint32_t id = 0, tx = 1, ty = 1, tz = 1, elen = 0, slen = 0;
    if (sscanf(line, "%*s %u %u %u %u %u %u", &id, &tx, &ty, &tz, &elen, &slen) != 6 || slen == 0 || (slen % 4) != 0) {
        slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad COMPILE syntax (expected SPIR-V binary)"); return;
    }
    char *entry = slime_gpu_read_cstr(elen);
    uint32_t *spv = (uint32_t *)slime_gpu_read_bytes(slen);
    if (!entry || !spv) {
        free(entry); free(spv); slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "short COMPILE payload"); return;
    }
    VkDescriptorType btypes[16];
    uint32_t nb = 0;
    if (!detect_spirv_bindings(spv, (size_t)(slen / 4u), btypes, &nb)) {
        free(spv); free(entry);
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "SPIR-V binding slot exceeds Vulkan runtime limit (16)");
        return;
    }
    VkShaderModuleCreateInfo smci = { .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = slen, .pCode = spv };
    VkShaderModule mod = VK_NULL_HANDLE;
    VkDescriptorSetLayout dsl = VK_NULL_HANDLE;
    VkPipelineLayout layout = VK_NULL_HANDLE;
    VkPipeline pipe = VK_NULL_HANDLE;
    const char *err_code = SLIME_GPU_ERR_SHADER;
    const char *err_msg = "vkCreateShaderModule rejected SPIR-V";
    VkResult vr = vkCreateShaderModule(g_dev, &smci, NULL, &mod);
    free(spv);
    if (vr != VK_SUCCESS) goto fail;

    VkDescriptorSetLayoutBinding dslb[16];
    for (uint32_t i = 0; i < nb; i++) {
        dslb[i] = (VkDescriptorSetLayoutBinding){ .binding = i, .descriptorType = btypes[i], .descriptorCount = 1, .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT };
    }
    VkDescriptorSetLayoutCreateInfo dslci = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = nb, .pBindings = dslb };
    err_msg = "vkCreateDescriptorSetLayout failed";
    if (vkCreateDescriptorSetLayout(g_dev, &dslci, NULL, &dsl) != VK_SUCCESS) goto fail;
    VkPipelineLayoutCreateInfo plci = { .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 1, .pSetLayouts = &dsl };
    err_msg = "vkCreatePipelineLayout failed";
    if (vkCreatePipelineLayout(g_dev, &plci, NULL, &layout) != VK_SUCCESS) goto fail;
    VkComputePipelineCreateInfo cpci = {
        .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = mod, .pName = entry },
        .layout = layout,
    };
    err_msg = "vkCreateComputePipelines failed";
    if (vkCreateComputePipelines(g_dev, VK_NULL_HANDLE, 1, &cpci, NULL, &pipe) != VK_SUCCESS) goto fail;
    int slot;
    SLIME_GPU_FIND_FREE(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, slot);
    err_code = SLIME_GPU_ERR_OOM; err_msg = "pipeline table full";
    if (slot < 0) goto fail;

    g_pipes[slot] = (VkPipeSlot){ .alive = 1, .id = id, .tx = tx, .ty = ty, .tz = tz, .num_bindings = nb, .module = mod, .dsl = dsl, .layout = layout, .pipeline = pipe };
    memcpy(g_pipes[slot].binding_types, btypes, sizeof(btypes));
    strncpy(g_pipes[slot].entry, entry, sizeof(g_pipes[slot].entry) - 1);
    free(entry);
    printf("OK {\"pipeline_id\":%u}\n", id);
    fflush(stdout);
    return;
fail:
    vk_destroy_pipe_objs(pipe, layout, dsl, mod);
    free(entry);
    slime_gpu_reply_err(err_code, err_msg);
}

static void handle_dispatch(const char *args) {
    if (g_inject_fault) {
        g_inject_fault = 0;
        slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected Vulkan queue fault");
        return;
    }
    SlimeGpuDispatch d;
    if (!slime_gpu_parse_dispatch(args, g_num_queues, 16, 0, &d)) return;
    VkPipeSlot *ps = find_pipe(d.pipe_id);
    if (!ps) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "unknown pipeline id"); return; }

    VkDescriptorSet dset = VK_NULL_HANDLE;
    VkCommandBuffer cmd = VK_NULL_HANDLE;
    VkQueryPool qp = VK_NULL_HANDLE;
    VkFence fence = VK_NULL_HANDLE;
    VkDescriptorSetAllocateInfo dsai = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, .descriptorPool = g_dpool, .descriptorSetCount = 1, .pSetLayouts = &ps->dsl };
    if (vkAllocateDescriptorSets(g_dev, &dsai, &dset) != VK_SUCCESS) {
        slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "vkAllocateDescriptorSets failed"); return;
    }
    VkDescriptorBufferInfo dbis[16];
    VkWriteDescriptorSet writes[16];
    for (uint32_t i = 0; i < d.nbufs; i++) {
        VkBufSlot *bs = find_buf(d.buf_ids[i]);
        if (!bs || d.buf_offs[i] > bs->bytes) {
            slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid buffer binding"); goto fail;
        }
        if (d.buf_offs[i] == bs->bytes) {
            slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "zero-length Vulkan descriptor range at buffer end is unsupported"); goto fail;
        }
        dbis[i] = (VkDescriptorBufferInfo){ bs->buf, d.buf_offs[i], bs->bytes - d.buf_offs[i] };
        writes[i] = (VkWriteDescriptorSet){ .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = dset, .dstBinding = i, .descriptorCount = 1, .descriptorType = ps->binding_types[i], .pBufferInfo = &dbis[i] };
    }
    if (d.nbufs) vkUpdateDescriptorSets(g_dev, d.nbufs, writes, 0, NULL);
    for (uint32_t i = 0; i < d.nwaits; i++) {
        VkFenceSlot *fs = find_fence(d.wait_fences[i]);
        if (fs && !vk_complete_fence(fs, "vkWaitForFences failed on dependency fence")) goto fail;
    }

    VkCommandBufferAllocateInfo cbai = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = g_pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1 };
    if (vkAllocateCommandBuffers(g_dev, &cbai, &cmd) != VK_SUCCESS || !cmd) {
        slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "vkAllocateCommandBuffers failed"); goto fail;
    }
    VkCommandBufferBeginInfo cbbi = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
    if (vkBeginCommandBuffer(cmd, &cbbi) != VK_SUCCESS) {
        slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "vkBeginCommandBuffer failed"); goto fail;
    }
    if (g_has_timestamps) {
        VkQueryPoolCreateInfo qpci = { .sType = VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = 2 };
        if (vkCreateQueryPool(g_dev, &qpci, NULL, &qp) == VK_SUCCESS) {
            vkCmdResetQueryPool(cmd, qp, 0, 2);
            vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, qp, 0);
        }
    }
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, ps->pipeline);
    vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, ps->layout, 0, 1, &dset, 0, NULL);
    if (d.indirect) {
        VkBufSlot *args_buf = find_buf((uint32_t)d.g0);
        if (!args_buf || d.g1 + 12 > args_buf->bytes) {
            vkEndCommandBuffer(cmd);
            slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid indirect args buffer"); goto fail;
        }
        vkCmdDispatchIndirect(cmd, args_buf->buf, d.g1);
    } else {
        vkCmdDispatch(cmd, (uint32_t)d.g0, (uint32_t)d.g1, (uint32_t)d.g2);
    }
    if (qp) vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, qp, 1);
    if (vkEndCommandBuffer(cmd) != VK_SUCCESS) {
        slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "vkEndCommandBuffer failed"); goto fail;
    }

    int fslot;
    SLIME_GPU_FIND_FREE(g_fences, SLIME_GPU_MAX_FENCES, active, fslot);
    if (fslot < 0) {
        for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) {
            if (g_fences[i].completed) { vk_free_fence_slot(&g_fences[i], 1); fslot = i; break; }
        }
    }
    if (fslot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "Vulkan fence table full"); goto fail; }

    VkFenceCreateInfo fci = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
    if (vkCreateFence(g_dev, &fci, NULL, &fence) != VK_SUCCESS) {
        slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "vkCreateFence failed"); goto fail;
    }
    VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd };
    VkResult sr = vkQueueSubmit(g_queues[d.qidx], 1, &si, fence);
    if (sr != VK_SUCCESS) {
        if (sr == VK_ERROR_DEVICE_LOST) g_device_lost = 1;
        slime_gpu_reply_err(sr == VK_ERROR_DEVICE_LOST ? SLIME_GPU_ERR_DEVICE_LOST : SLIME_GPU_ERR_QUEUE_FAULT,
                            "vkQueueSubmit failed");
        goto fail;
    }
    uint64_t fid = g_next_fence++;
    g_fences[fslot] = (VkFenceSlot){1, fid, fence, cmd, dset, qp, qp != VK_NULL_HANDLE, 0, 0};
    if (d.async_mode) {
        printf("OK {\"fence\":%" PRIu64 "}\n", fid);
    } else {
        if (!vk_complete_fence(&g_fences[fslot], "vkWaitForFences failed")) return;
        printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", fid, g_fences[fslot].gpu_ns);
    }
    fflush(stdout);
    return;
fail:
    vk_discard_cmd(fence, cmd, qp, dset);
}

int main(void) {
    if (!init_vulkan()) {
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no Vulkan 1.2 compute device available");
        return 2;
    }
    char line[SLIME_GPU_CMD_LINE_CAP], cmd[64];
    int rc;
    while ((rc = slime_gpu_read_cmd(line, sizeof(line), cmd)) != 0) {
        if (rc < 0) continue;
        if (strcmp(cmd, "QUIT") == 0) {
            destroy_all_resources();
            vkDestroyDescriptorPool(g_dev, g_dpool, NULL);
            vkDestroyCommandPool(g_dev, g_pool, NULL);
            vkDestroyDevice(g_dev, NULL);
            vkDestroyInstance(g_inst, NULL);
            puts("OK bye"); fflush(stdout);
            return 0;
        }
        if (strcmp(cmd, "PROBE") == 0) { handle_probe(); continue; }
        if (strcmp(cmd, "FAULT") == 0) { slime_gpu_handle_fault(line, &g_inject_fault, &g_device_lost); continue; }
        if (strcmp(cmd, "RECOVER") == 0) {
            destroy_all_resources();
            g_device_lost = 0; g_inject_fault = 0; g_epoch++;
            printf("OK {\"epoch\":%" PRIu64 "}\n", g_epoch); fflush(stdout);
            continue;
        }
        if (g_device_lost) {
            slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); continue;
        }
        if (strcmp(cmd, "ALLOC") == 0) { handle_alloc(line); continue; }
        if (strcmp(cmd, "FREE") == 0) {
            uint32_t id = 0; sscanf(line, "%*s %u", &id);
            VkBufSlot *b = find_buf(id);
            if (!b) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); continue; }
            vkDeviceWaitIdle(g_dev);
            vk_destroy_buf_slot(b);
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
            if (is_write && len && !tmp) {
                slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "short WRITE payload"); continue;
            }
            VkBufSlot *b = find_buf(id);
            if (!b || off > b->bytes || len > b->bytes - off) {
                free(tmp);
                slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, is_write ? "invalid WRITE buffer/range" : "invalid READ buffer/range");
                continue;
            }
            if (is_write) {
                if (len) memcpy((uint8_t *)b->mapped + off, tmp, (size_t)len);
                free(tmp);
                puts("OK written");
            } else {
                printf("OK %" PRIu64 "\n", len);
                if (len) fwrite((const uint8_t *)b->mapped + off, 1, (size_t)len, stdout);
            }
            fflush(stdout);
            continue;
        }
        if (strcmp(cmd, "COMPILE") == 0) { handle_compile(line); continue; }
        if (strcmp(cmd, "DISPATCH") == 0) { handle_dispatch(line + strlen(cmd)); continue; }
        if (strcmp(cmd, "POLL") == 0 || strcmp(cmd, "WAIT") == 0) {
            uint64_t f = 0; sscanf(line, "%*s %" SCNu64, &f);
            VkFenceSlot *fs = find_fence(f);
            if (!fs) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); continue; }
            if (cmd[0] == 'P') {
                if (!fs->completed && vkGetFenceStatus(g_dev, fs->fence) == VK_SUCCESS) {
                    fs->gpu_ns = read_qpool_ns(fs);
                    fs->completed = 1;
                }
                if (fs->completed) printf("OK {\"done\":true,\"gpu_ns\":%" PRIu64 "}\n", fs->gpu_ns);
                else puts("OK {\"done\":false}");
            } else {
                if (!vk_complete_fence(fs, "vkWaitForFences failed")) continue;
                printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", f, fs->gpu_ns);
            }
            fflush(stdout);
            continue;
        }
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "command unsupported on Vulkan runtime");
    }
    return 0;
}

#endif
