/* Direct Vulkan 1.2/1.3+ native runtime for Slime (`slime-gpu` G06 / G08 / T05).
 * Supports stdio RPC and optional in-process zero-RPC shared library (`-DSLIME_GPU_LIB`). */
#include "slime_gpu_rpc_common.h"

#if defined(__has_include) && __has_include(<vulkan/vulkan.h>) && !defined(SLIME_GPU_NO_VULKAN)
#define SLIME_HAVE_VULKAN 1
#include <vulkan/vulkan.h>
#else
#define SLIME_HAVE_VULKAN 0
#endif

#if !SLIME_HAVE_VULKAN
#ifdef SLIME_GPU_LIB
SLIME_GPU_INPROC_STUBS("Vulkan SDK/headers not installed on this build host")
#else
int main(void) { return slime_gpu_stub_main("Vulkan SDK/headers not installed on this build host"); }
#endif
#else

typedef struct { int alive; uint32_t id, usage; uint64_t bytes; VkBuffer buf; VkDeviceMemory mem; void *mapped; } VkBufSlot;
typedef struct { int alive; uint32_t id, w, h, bpp; VkFormat fmt; VkImage img; VkDeviceMemory mem; VkImageView view; int in_general; } VkTexSlot;
typedef struct { int alive; uint32_t id, tx, ty, tz, num_bindings; VkDescriptorType binding_types[SLIME_GPU_MAX_DISPATCH_BUFS]; char entry[128]; VkShaderModule module; VkDescriptorSetLayout dsl; VkPipelineLayout layout; VkPipeline pipeline; } VkPipeSlot;
typedef struct { int active, has_timestamps, completed; uint64_t fence_id, gpu_ns; VkFence fence; VkCommandBuffer cmd; VkDescriptorSet dset; VkQueryPool qpool; } VkFenceSlot;

static VkInstance g_inst = VK_NULL_HANDLE; static VkPhysicalDevice g_phys = VK_NULL_HANDLE; static VkPhysicalDeviceProperties g_props;
static VkDevice g_dev = VK_NULL_HANDLE; static uint32_t g_qfamily = 0, g_num_queues = 1, g_subgroup_size = 0;
static VkQueue g_queues[SLIME_GPU_MAX_QUEUES]; static VkCommandPool g_pool = VK_NULL_HANDLE; static VkDescriptorPool g_dpool = VK_NULL_HANDLE;
static VkBufSlot g_zero_buf;
static int g_has_f16 = 0, g_has_sg_ext = 0, g_has_sg_ctrl = 0, g_has_graphics = 0;
static int g_has_subgroups = 0, g_has_subgroup_arith = 0, g_has_subgroup_ballot = 0, g_has_subgroup_shuffle = 0, g_has_timestamps = 0;
static float g_timestamp_period = 0.0f; static uint64_t g_next_fence = 1, g_epoch = 1;
static int g_device_lost = 0, g_inject_fault = 0, g_math_mode = 0;
static VkBufSlot g_bufs[SLIME_GPU_MAX_BUFFERS]; static VkTexSlot g_texs[SLIME_GPU_MAX_TEXTURES];
static VkPipeSlot g_pipes[SLIME_GPU_MAX_PIPELINES]; static VkFenceSlot g_fences[SLIME_GPU_MAX_FENCES];

static VkBufSlot *find_buf(uint32_t id) { SLIME_GPU_FIND_ID(g_bufs, SLIME_GPU_MAX_BUFFERS, alive, id, id); }
static VkTexSlot *find_tex(uint32_t id) { SLIME_GPU_FIND_ID(g_texs, SLIME_GPU_MAX_TEXTURES, alive, id, id); }
static VkPipeSlot *find_pipe(uint32_t id) { SLIME_GPU_FIND_ID(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, id, id); }
static VkFenceSlot *find_fence(uint64_t f) { SLIME_GPU_FIND_ID(g_fences, SLIME_GPU_MAX_FENCES, active, fence_id, f); }

static int id_in_list(const uint32_t *arr, uint32_t n, uint32_t v) { for (uint32_t i = 0; i < n; i++) if (arr[i] == v) return 1; return 0; }
static int spirv_has_fast_math(const uint32_t *spv, size_t nwords) {
    for (size_t pos = 5; pos < nwords; ) {
        uint32_t wc = spv[pos] >> 16, op = spv[pos] & 0xffffu; if (wc == 0 || pos + wc > nwords) break;
        if ((op == 71u && wc >= 4u && spv[pos + 2] == 40u && spv[pos + 3] != 0u) || (op == 72u && wc >= 5u && spv[pos + 3] == 40u && spv[pos + 4] != 0u)) return 1;
        pos += wc;
    }
    return 0;
}
static int detect_spirv_bindings(const uint32_t *spv, size_t nwords, VkDescriptorType types[SLIME_GPU_MAX_DISPATCH_BUFS], uint32_t *out_count) {
    for (uint32_t i = 0; i < SLIME_GPU_MAX_DISPATCH_BUFS; i++) types[i] = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
    if (nwords < 5) { *out_count = 0; return 1; }
    uint32_t img_types[32], img_ptrs[32], nimg = 0, niptr = 0, nvars = 0;
    typedef struct { uint32_t id, ty, binding, sc, desc_set; int has_bind; } VarInfo;
    VarInfo vars[64];
    for (size_t pos = 5; pos < nwords; ) {
        uint32_t wc = spv[pos] >> 16, op = spv[pos] & 0xffffu; if (wc == 0 || pos + wc > nwords) break;
        if (op == 25u && wc >= 9u && spv[pos + 7] == 2u && nimg < 32) img_types[nimg++] = spv[pos + 1];
        else if (op == 32u && wc >= 4u && spv[pos + 2] == 0u && niptr < 32 && id_in_list(img_types, nimg, spv[pos + 3])) img_ptrs[niptr++] = spv[pos + 1];
        else if (op == 59u && wc >= 4u && nvars < 64) { uint32_t sc = spv[pos + 3]; if (sc == 2u || sc == 12u || (sc == 0u && id_in_list(img_ptrs, niptr, spv[pos + 1]))) vars[nvars++] = (VarInfo){ spv[pos + 2], spv[pos + 1], 0u, sc, 0u, 0 }; }
        pos += wc;
    }
    for (size_t pos = 5; pos < nwords; ) {
        uint32_t wc = spv[pos] >> 16, op = spv[pos] & 0xffffu; if (wc == 0 || pos + wc > nwords) break;
        if (op == 71u && wc >= 4u) for (uint32_t v = 0; v < nvars; v++) if (vars[v].id == spv[pos + 1]) { if (spv[pos + 2] == 33u) { vars[v].binding = spv[pos + 3]; vars[v].has_bind = 1; } else if (spv[pos + 2] == 34u) vars[v].desc_set = spv[pos + 3]; }
        pos += wc;
    }
    uint32_t max_b = 0; int any = 0;
    for (uint32_t v = 0; v < nvars; v++) {
        if (!vars[v].has_bind || vars[v].desc_set != 0u) continue;
        if (vars[v].binding >= SLIME_GPU_MAX_DISPATCH_BUFS) return 0;
        types[vars[v].binding] = (vars[v].sc == 2u) ? VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER : (vars[v].sc == 0u) ? VK_DESCRIPTOR_TYPE_STORAGE_IMAGE : VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
        if (!any || vars[v].binding > max_b) { max_b = vars[v].binding; any = 1; }
    }
    *out_count = any ? (max_b + 1u) : 0u; return 1;
}
static const char *vk_device_class(VkPhysicalDeviceType t) {
    return t == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU ? "DISCRETE_GPU" : t == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU ? "INTEGRATED_GPU"
         : t == VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU ? "VIRTUAL_GPU" : t == VK_PHYSICAL_DEVICE_TYPE_CPU ? "CPU" : "UNKNOWN";
}
static uint32_t find_mem_type(uint32_t bits, VkMemoryPropertyFlags want) {
    VkPhysicalDeviceMemoryProperties mp; vkGetPhysicalDeviceMemoryProperties(g_phys, &mp);
    for (uint32_t i = 0; i < mp.memoryTypeCount; i++) if ((bits & (1u << i)) && (mp.memoryTypes[i].propertyFlags & want) == want) return i;
    return UINT32_MAX;
}
static void vk_destroy_buf_slot(VkBufSlot *b) { if (b->mapped && b->mem) vkUnmapMemory(g_dev, b->mem); if (b->buf) vkDestroyBuffer(g_dev, b->buf, NULL); if (b->mem) vkFreeMemory(g_dev, b->mem, NULL); *b = (VkBufSlot){0}; }
static void vk_destroy_tex_slot(VkTexSlot *t) { if (t->view) vkDestroyImageView(g_dev, t->view, NULL); if (t->img) vkDestroyImage(g_dev, t->img, NULL); if (t->mem) vkFreeMemory(g_dev, t->mem, NULL); *t = (VkTexSlot){0}; }
static void vk_destroy_pipe_objs(VkPipeline p, VkPipelineLayout l, VkDescriptorSetLayout d, VkShaderModule m) { if (p) vkDestroyPipeline(g_dev, p, NULL); if (l) vkDestroyPipelineLayout(g_dev, l, NULL); if (d) vkDestroyDescriptorSetLayout(g_dev, d, NULL); if (m) vkDestroyShaderModule(g_dev, m, NULL); }
static void vk_discard_cmd(VkFence f, VkCommandBuffer c, VkQueryPool q, VkDescriptorSet d) { if (f) vkDestroyFence(g_dev, f, NULL); if (c) vkFreeCommandBuffers(g_dev, g_pool, 1, &c); if (q) vkDestroyQueryPool(g_dev, q, NULL); if (d) vkFreeDescriptorSets(g_dev, g_dpool, 1, &d); }
static void vk_free_fence_slot(VkFenceSlot *fs, int free_dset) { vk_discard_cmd(fs->fence, fs->cmd, fs->qpool, free_dset ? fs->dset : VK_NULL_HANDLE); fs->active = 0; }
static void destroy_all_resources(void) {
    if (!g_dev) return; vkDeviceWaitIdle(g_dev);
    for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) if (g_fences[i].active) vk_free_fence_slot(&g_fences[i], 0);
    for (int i = 0; i < SLIME_GPU_MAX_PIPELINES; i++) if (g_pipes[i].alive) { vk_destroy_pipe_objs(g_pipes[i].pipeline, g_pipes[i].layout, g_pipes[i].dsl, g_pipes[i].module); g_pipes[i].alive = 0; }
    for (int i = 0; i < SLIME_GPU_MAX_TEXTURES; i++) if (g_texs[i].alive) vk_destroy_tex_slot(&g_texs[i]);
    for (int i = 0; i < SLIME_GPU_MAX_BUFFERS; i++) if (g_bufs[i].alive) vk_destroy_buf_slot(&g_bufs[i]);
    if (g_dpool) vkResetDescriptorPool(g_dev, g_dpool, 0);
}
static void shutdown_vulkan(void) {
    destroy_all_resources();
    if (g_dev) { vk_destroy_buf_slot(&g_zero_buf); if (g_dpool) vkDestroyDescriptorPool(g_dev, g_dpool, NULL); if (g_pool) vkDestroyCommandPool(g_dev, g_pool, NULL); vkDestroyDevice(g_dev, NULL); }
    if (g_inst) vkDestroyInstance(g_inst, NULL);
    g_inst = VK_NULL_HANDLE; g_phys = VK_NULL_HANDLE; g_dev = VK_NULL_HANDLE; g_pool = VK_NULL_HANDLE; g_dpool = VK_NULL_HANDLE;
    g_device_lost = 0; g_inject_fault = 0; g_math_mode = 0; g_has_graphics = 0; g_next_fence = 1; g_epoch = 1;
}
static int vk_create_host_buf(uint64_t bytes, VkBufSlot *out, const char **err_out) {
    VkBufferCreateInfo bi = { .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = bytes, .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT | VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT, .sharingMode = VK_SHARING_MODE_EXCLUSIVE };
    VkBuffer buf = VK_NULL_HANDLE; VkDeviceMemory mem = VK_NULL_HANDLE; void *mapped = NULL; const char *err = "vkCreateBuffer failed";
    if (vkCreateBuffer(g_dev, &bi, NULL, &buf) != VK_SUCCESS) goto fail;
    VkMemoryRequirements req; vkGetBufferMemoryRequirements(g_dev, buf, &req);
    uint32_t mt = find_mem_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    err = "no host-visible coherent memory"; if (mt == UINT32_MAX) goto fail;
    VkMemoryAllocateInfo ai = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = req.size, .memoryTypeIndex = mt };
    err = "vkAllocateMemory failed"; if (vkAllocateMemory(g_dev, &ai, NULL, &mem) != VK_SUCCESS) goto fail;
    err = "vkBindBufferMemory failed"; if (vkBindBufferMemory(g_dev, buf, mem, 0) != VK_SUCCESS) goto fail;
    err = "vkMapMemory failed"; if (vkMapMemory(g_dev, mem, 0, bytes, 0, &mapped) != VK_SUCCESS || !mapped) goto fail;
    memset(mapped, 0, (size_t)bytes); out->buf = buf; out->mem = mem; out->mapped = mapped; out->bytes = bytes; return 1;
fail:
    if (buf) vkDestroyBuffer(g_dev, buf, NULL); if (mem) vkFreeMemory(g_dev, mem, NULL); if (err_out) *err_out = err; return 0;
}
static int vk_create_img2d(uint32_t w, uint32_t h, VkFormat fmt, VkImageUsageFlags usage, VkImage *img, VkDeviceMemory *mem, VkImageView *view) {
    VkImageCreateInfo ii = { .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D, .format = fmt, .extent = { w, h, 1 }, .mipLevels = 1, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL, .usage = usage, .sharingMode = VK_SHARING_MODE_EXCLUSIVE, .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED };
    if (vkCreateImage(g_dev, &ii, NULL, img) != VK_SUCCESS) return 0;
    VkMemoryRequirements req; vkGetImageMemoryRequirements(g_dev, *img, &req);
    uint32_t mt = find_mem_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT); if (mt == UINT32_MAX) mt = find_mem_type(req.memoryTypeBits, 0);
    VkMemoryAllocateInfo ai = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = req.size, .memoryTypeIndex = mt };
    if (mt == UINT32_MAX || vkAllocateMemory(g_dev, &ai, NULL, mem) != VK_SUCCESS || vkBindImageMemory(g_dev, *img, *mem, 0) != VK_SUCCESS) return 0;
    VkImageViewCreateInfo vi = { .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = *img, .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = fmt, .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 } };
    return vkCreateImageView(g_dev, &vi, NULL, view) == VK_SUCCESS;
}
static int init_vulkan(void) {
    VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "slime-rt-gpu", .apiVersion = VK_API_VERSION_1_3 };
    VkInstanceCreateInfo ici = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app };
    if (vkCreateInstance(&ici, NULL, &g_inst) != VK_SUCCESS) return 0;
    uint32_t count = 0; vkEnumeratePhysicalDevices(g_inst, &count, NULL); if (!count) return 0;
    VkPhysicalDevice *devs = (VkPhysicalDevice *)calloc(count, sizeof(VkPhysicalDevice)); if (!devs) return 0;
    vkEnumeratePhysicalDevices(g_inst, &count, devs); g_phys = devs[0]; int best_rank = -1;
    for (uint32_t i = 0; i < count; i++) {
        VkPhysicalDeviceProperties p; vkGetPhysicalDeviceProperties(devs[i], &p);
        int rank = p.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU ? 3 : p.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU ? 2 : p.deviceType == VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU ? 1 : 0;
        if (rank > best_rank) { best_rank = rank; g_phys = devs[i]; }
    }
    free(devs); vkGetPhysicalDeviceProperties(g_phys, &g_props);
    g_timestamp_period = g_props.limits.timestampPeriod; g_has_timestamps = g_props.limits.timestampComputeAndGraphics && g_timestamp_period > 0.0f;
    VkPhysicalDeviceSubgroupProperties sg = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SUBGROUP_PROPERTIES };
    VkPhysicalDeviceProperties2 props2 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &sg };
    vkGetPhysicalDeviceProperties2(g_phys, &props2);
    int sg_cs = (sg.supportedStages & VK_SHADER_STAGE_COMPUTE_BIT) != 0;
    g_subgroup_size = sg_cs ? sg.subgroupSize : 0; g_has_subgroups = sg_cs && (sg.supportedOperations & VK_SUBGROUP_FEATURE_BASIC_BIT) != 0;
    g_has_subgroup_arith = sg_cs && (sg.supportedOperations & VK_SUBGROUP_FEATURE_ARITHMETIC_BIT) != 0;
    g_has_subgroup_ballot = sg_cs && (sg.supportedOperations & VK_SUBGROUP_FEATURE_BALLOT_BIT) != 0;
    g_has_subgroup_shuffle = sg_cs && (sg.supportedOperations & VK_SUBGROUP_FEATURE_SHUFFLE_BIT) != 0;
    VkPhysicalDeviceVulkan13Features f13 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES };
    VkPhysicalDeviceVulkan12Features f12 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, .pNext = &f13 };
    VkPhysicalDeviceFeatures2 f2 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &f12 };
    vkGetPhysicalDeviceFeatures2(g_phys, &f2);
    g_has_f16 = f12.shaderFloat16 ? 1 : 0; g_has_sg_ext = f12.shaderSubgroupExtendedTypes ? 1 : 0; g_has_sg_ctrl = f13.subgroupSizeControl ? 1 : 0;
    uint32_t qcount = 0; vkGetPhysicalDeviceQueueFamilyProperties(g_phys, &qcount, NULL);
    VkQueueFamilyProperties *qprops = (VkQueueFamilyProperties *)calloc(qcount, sizeof(VkQueueFamilyProperties)); if (!qprops) return 0;
    vkGetPhysicalDeviceQueueFamilyProperties(g_phys, &qcount, qprops); int found = 0;
    for (int pass = 0; pass < 2 && !found; pass++) for (uint32_t i = 0; i < qcount; i++) {
        VkQueueFlags want = pass == 0 ? (VK_QUEUE_COMPUTE_BIT | VK_QUEUE_GRAPHICS_BIT) : VK_QUEUE_COMPUTE_BIT;
        if ((qprops[i].queueFlags & want) == want) { g_qfamily = i; g_num_queues = qprops[i].queueCount < SLIME_GPU_MAX_QUEUES ? qprops[i].queueCount : SLIME_GPU_MAX_QUEUES; g_has_graphics = (qprops[i].queueFlags & VK_QUEUE_GRAPHICS_BIT) != 0; found = 1; break; }
    }
    free(qprops); if (!found) return 0;
    float prios[SLIME_GPU_MAX_QUEUES] = { 1.0f, 1.0f, 1.0f, 1.0f };
    VkDeviceQueueCreateInfo qci = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = g_qfamily, .queueCount = g_num_queues, .pQueuePriorities = prios };
    VkPhysicalDeviceVulkan13Features en13 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_3_FEATURES, .subgroupSizeControl = g_has_sg_ctrl ? VK_TRUE : VK_FALSE };
    VkPhysicalDeviceVulkan12Features en12 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES, .pNext = g_has_sg_ctrl ? &en13 : NULL, .shaderFloat16 = g_has_f16 ? VK_TRUE : VK_FALSE, .shaderSubgroupExtendedTypes = g_has_sg_ext ? VK_TRUE : VK_FALSE };
    VkDeviceCreateInfo dci = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = (g_has_f16 || g_has_sg_ext || g_has_sg_ctrl) ? (void *)&en12 : NULL, .queueCreateInfoCount = 1, .pQueueCreateInfos = &qci };
    if (vkCreateDevice(g_phys, &dci, NULL, &g_dev) != VK_SUCCESS) return 0;
    for (uint32_t i = 0; i < g_num_queues; i++) vkGetDeviceQueue(g_dev, g_qfamily, i, &g_queues[i]);
    VkCommandPoolCreateInfo pci = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = g_qfamily };
    VkDescriptorPoolSize dps[] = { { VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 2048 }, { VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, 512 }, { VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 256 } };
    VkDescriptorPoolCreateInfo dpci = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .flags = VK_DESCRIPTOR_POOL_CREATE_FREE_DESCRIPTOR_SET_BIT, .maxSets = 1024, .poolSizeCount = 3, .pPoolSizes = dps };
    return vkCreateCommandPool(g_dev, &pci, NULL, &g_pool) == VK_SUCCESS && vkCreateDescriptorPool(g_dev, &dpci, NULL, &g_dpool) == VK_SUCCESS && vk_create_host_buf(4u, &g_zero_buf, NULL);
}
static void handle_probe(void) {
    char driver_ver[64], features[256];
    snprintf(driver_ver, sizeof(driver_ver), "Vulkan %u.%u.%u", VK_API_VERSION_MAJOR(g_props.apiVersion), VK_API_VERSION_MINOR(g_props.apiVersion), VK_API_VERSION_PATCH(g_props.apiVersion));
    snprintf(features, sizeof(features), "\"storage_atomics_u32\",\"storage_atomics_i32\",\"storage_textures\",\"indirect_dispatch\",\"async_readback\"%s%s%s%s%s%s%s",
             g_has_timestamps ? ",\"timestamp_query\"" : "", g_has_subgroups ? ",\"subgroups\"" : "", g_has_subgroup_arith ? ",\"subgroup_arithmetic\"" : "",
             g_has_subgroup_ballot ? ",\"subgroup_ballot\"" : "", g_has_subgroup_shuffle ? ",\"subgroup_shuffle\"" : "", g_has_f16 ? ",\"half_float\"" : "", g_num_queues > 1 ? ",\"multi_queue\"" : "");
    SlimeGpuProbe p = { .backend = "vulkan", .device_name = g_props.deviceName, .vendor = slime_gpu_vendor_name(g_props.vendorID),
        .vendor_id = g_props.vendorID, .device_id = g_props.deviceID, .architecture = "vulkan", .driver_version = driver_ver,
        .device_class = vk_device_class(g_props.deviceType), .epoch = g_epoch, .max_buffer_bytes = (uint64_t)g_props.limits.maxStorageBufferRange,
        .max_workgroup_storage_bytes = g_props.limits.maxComputeSharedMemorySize, .max_workgroup_x = g_props.limits.maxComputeWorkGroupSize[0],
        .max_workgroup_y = g_props.limits.maxComputeWorkGroupSize[1], .max_workgroup_z = g_props.limits.maxComputeWorkGroupSize[2],
        .max_queues = g_num_queues, .subgroup_size = g_subgroup_size, .features_json = features };
    slime_gpu_print_probe_json(&p);
}
static uint64_t read_qpool_ns(VkFenceSlot *fs) {
    uint64_t ts[2] = {0, 0};
    return (fs->has_timestamps && fs->qpool && vkGetQueryPoolResults(g_dev, fs->qpool, 0, 2, sizeof(ts), ts, sizeof(uint64_t), VK_QUERY_RESULT_64_BIT) == VK_SUCCESS && ts[1] >= ts[0]) ? (uint64_t)((double)(ts[1] - ts[0]) * (double)g_timestamp_period) : 0;
}
static int vk_complete_fence(VkFenceSlot *fs, const char *err_msg) {
    if (fs->completed) return 1;
    VkResult wr = vkWaitForFences(g_dev, 1, &fs->fence, VK_TRUE, UINT64_MAX);
    if (wr != VK_SUCCESS) { if (wr == VK_ERROR_DEVICE_LOST) g_device_lost = 1; slime_gpu_reply_err(wr == VK_ERROR_DEVICE_LOST ? SLIME_GPU_ERR_DEVICE_LOST : SLIME_GPU_ERR_QUEUE_FAULT, err_msg); return 0; }
    fs->gpu_ns = read_qpool_ns(fs); fs->completed = 1; return 1;
}
static int vk_begin_cmd(VkCommandBuffer *cmd) {
    VkCommandBufferAllocateInfo cbai = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = g_pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1 };
    VkCommandBufferBeginInfo cbbi = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
    return vkAllocateCommandBuffers(g_dev, &cbai, cmd) == VK_SUCCESS && vkBeginCommandBuffer(*cmd, &cbbi) == VK_SUCCESS;
}
static void do_alloc(uint32_t id, uint64_t bytes, uint32_t usage) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); return; }
    if (!bytes) bytes = 4; int slot; SLIME_GPU_FIND_FREE(g_bufs, SLIME_GPU_MAX_BUFFERS, alive, slot);
    if (slot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "buffer table full"); return; }
    VkBufSlot nb = { .alive = 1, .id = id, .usage = usage }; const char *err = "alloc failed";
    if (!vk_create_host_buf(bytes, &nb, &err)) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, err); return; }
    g_bufs[slot] = nb; if (!g_rt_inproc) { printf("OK {\"allocated\":%" PRIu64 "}\n", bytes); fflush(stdout); }
}
static void do_free(uint32_t id) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); return; }
    VkBufSlot *b = find_buf(id); if (!b) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown buffer id"); return; }
    vkDeviceWaitIdle(g_dev); vk_destroy_buf_slot(b); if (!g_rt_inproc) { puts("OK freed"); fflush(stdout); }
}
static void do_compile(uint32_t id, uint32_t tx, uint32_t ty, uint32_t tz, const char *entry, const uint32_t *spv, uint32_t slen) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); return; }
    if (!entry || !spv || !slen || (slen % 4)) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad COMPILE payload (expected SPIR-V binary)"); return; }
    if ((g_math_mode == 1 || g_math_mode == 2) && spirv_has_fast_math(spv, (size_t)(slen / 4u))) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "SPIR-V FPFastMathMode rejected under strict/safe MATH_MODE"); return; }
    VkDescriptorType btypes[SLIME_GPU_MAX_DISPATCH_BUFS]; uint32_t nb = 0;
    if (!detect_spirv_bindings(spv, (size_t)(slen / 4u), btypes, &nb)) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "SPIR-V binding slot exceeds Vulkan runtime limit (30)"); return; }
    VkShaderModuleCreateInfo smci = { .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = slen, .pCode = spv };
    VkShaderModule mod = VK_NULL_HANDLE; VkDescriptorSetLayout dsl = VK_NULL_HANDLE; VkPipelineLayout layout = VK_NULL_HANDLE; VkPipeline pipe = VK_NULL_HANDLE;
    const char *ec = SLIME_GPU_ERR_SHADER, *em = "vkCreateShaderModule rejected SPIR-V";
    if (vkCreateShaderModule(g_dev, &smci, NULL, &mod) != VK_SUCCESS) goto fail;
    VkDescriptorSetLayoutBinding dslb[SLIME_GPU_MAX_DISPATCH_BUFS];
    for (uint32_t i = 0; i < nb; i++) dslb[i] = (VkDescriptorSetLayoutBinding){ .binding = i, .descriptorType = btypes[i], .descriptorCount = 1, .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT };
    VkDescriptorSetLayoutCreateInfo dslci = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = nb, .pBindings = dslb };
    em = "vkCreateDescriptorSetLayout failed"; if (vkCreateDescriptorSetLayout(g_dev, &dslci, NULL, &dsl) != VK_SUCCESS) goto fail;
    VkPipelineLayoutCreateInfo plci = { .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 1, .pSetLayouts = &dsl };
    em = "vkCreatePipelineLayout failed"; if (vkCreatePipelineLayout(g_dev, &plci, NULL, &layout) != VK_SUCCESS) goto fail;
    VkComputePipelineCreateInfo cpci = { .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .stage = { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = mod, .pName = entry }, .layout = layout };
    em = "vkCreateComputePipelines failed"; if (vkCreateComputePipelines(g_dev, VK_NULL_HANDLE, 1, &cpci, NULL, &pipe) != VK_SUCCESS) goto fail;
    int slot; SLIME_GPU_FIND_FREE(g_pipes, SLIME_GPU_MAX_PIPELINES, alive, slot); ec = SLIME_GPU_ERR_OOM; em = "pipeline table full"; if (slot < 0) goto fail;
    g_pipes[slot] = (VkPipeSlot){ .alive = 1, .id = id, .tx = tx, .ty = ty, .tz = tz, .num_bindings = nb, .module = mod, .dsl = dsl, .layout = layout, .pipeline = pipe };
    memcpy(g_pipes[slot].binding_types, btypes, sizeof(btypes)); strncpy(g_pipes[slot].entry, entry, sizeof(g_pipes[slot].entry) - 1);
    if (!g_rt_inproc) { printf("OK {\"pipeline_id\":%u}\n", id); fflush(stdout); } return;
fail:
    vk_destroy_pipe_objs(pipe, layout, dsl, mod); slime_gpu_reply_err(ec, em);
}
static void submit_vk_cmd(VkCommandBuffer cmd, VkDescriptorSet dset, VkQueryPool qp, uint32_t qidx, int async_mode, uint64_t *out_fence, uint64_t *out_ns) {
    int fslot; SLIME_GPU_FIND_FREE(g_fences, SLIME_GPU_MAX_FENCES, active, fslot);
    if (fslot < 0) for (int i = 0; i < SLIME_GPU_MAX_FENCES; i++) if (g_fences[i].completed) { vk_free_fence_slot(&g_fences[i], 1); fslot = i; break; }
    VkFence fence = VK_NULL_HANDLE; VkFenceCreateInfo fci = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
    if (fslot < 0 || vkCreateFence(g_dev, &fci, NULL, &fence) != VK_SUCCESS) { vk_discard_cmd(fence, cmd, qp, dset); slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "Vulkan fence alloc failed"); return; }
    VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd }; VkResult sr = vkQueueSubmit(g_queues[qidx], 1, &si, fence);
    if (sr != VK_SUCCESS) { if (sr == VK_ERROR_DEVICE_LOST) g_device_lost = 1; vk_discard_cmd(fence, cmd, qp, dset); slime_gpu_reply_err(sr == VK_ERROR_DEVICE_LOST ? SLIME_GPU_ERR_DEVICE_LOST : SLIME_GPU_ERR_QUEUE_FAULT, "vkQueueSubmit failed"); return; }
    uint64_t fid = g_next_fence++; g_fences[fslot] = (VkFenceSlot){ 1, qp != VK_NULL_HANDLE, 0, fid, 0, fence, cmd, dset, qp }; if (out_fence) *out_fence = fid;
    if (async_mode) { if (out_ns) *out_ns = 0; if (!g_rt_inproc) { printf("OK {\"fence\":%" PRIu64 "}\n", fid); fflush(stdout); } }
    else if (vk_complete_fence(&g_fences[fslot], "vkWaitForFences failed")) { if (out_ns) *out_ns = g_fences[fslot].gpu_ns; if (!g_rt_inproc) { printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", fid, g_fences[fslot].gpu_ns); fflush(stdout); } }
}
static void vk_img_barrier(VkCommandBuffer cmd, VkImage img, VkImageLayout old_l, VkImageLayout new_l, VkAccessFlags sa, VkAccessFlags da, VkPipelineStageFlags ss, VkPipelineStageFlags ds) {
    VkImageMemoryBarrier b = { .sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .srcAccessMask = sa, .dstAccessMask = da, .oldLayout = old_l, .newLayout = new_l, .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .image = img, .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 } };
    vkCmdPipelineBarrier(cmd, ss, ds, 0, 0, NULL, 0, NULL, 1, &b);
}
static void do_copy(uint32_t qidx, int async_mode, uint32_t dst_id, uint64_t dst_off, uint32_t src_id, uint64_t src_off, uint64_t len, const uint64_t *waits, uint32_t nwaits, uint64_t *out_fence, uint64_t *out_ns) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); return; }
    if (g_inject_fault) { g_inject_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected Vulkan queue fault"); return; }
    if (qidx >= g_num_queues || nwaits > SLIME_GPU_MAX_DISPATCH_WAITS) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "invalid COPY queue or wait count"); return; }
    VkBufSlot *src = find_buf(src_id), *dst = find_buf(dst_id);
    if (!src || !dst) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown COPY buffer id"); return; }
    if (src_off > src->bytes || len > src->bytes - src_off || dst_off > dst->bytes || len > dst->bytes - dst_off) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "COPY range out of bounds"); return; }
    if (src_id == dst_id && len > 0 && src_off < dst_off + len && dst_off < src_off + len) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "overlapping in-place COPY unsupported"); return; }
    for (uint32_t i = 0; i < nwaits; i++) { VkFenceSlot *fs = find_fence(waits[i]); if (fs && !vk_complete_fence(fs, "COPY dep fence failed")) return; }
    VkCommandBuffer cmd = VK_NULL_HANDLE; VkQueryPool qp = VK_NULL_HANDLE;
    if (!vk_begin_cmd(&cmd)) { vk_discard_cmd(VK_NULL_HANDLE, cmd, qp, VK_NULL_HANDLE); slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "COPY cmd setup failed"); return; }
    if (g_has_timestamps) { VkQueryPoolCreateInfo qpci = { .sType = VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = 2 }; if (vkCreateQueryPool(g_dev, &qpci, NULL, &qp) == VK_SUCCESS) { vkCmdResetQueryPool(cmd, qp, 0, 2); vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, qp, 0); } }
    if (len > 0) { VkBufferCopy bc = { src_off, dst_off, len }; vkCmdCopyBuffer(cmd, src->buf, dst->buf, 1, &bc); }
    if (qp) vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, qp, 1);
    if (vkEndCommandBuffer(cmd) != VK_SUCCESS) { vk_discard_cmd(VK_NULL_HANDLE, cmd, qp, VK_NULL_HANDLE); slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "vkEndCommandBuffer failed"); return; }
    submit_vk_cmd(cmd, VK_NULL_HANDLE, qp, qidx, async_mode, out_fence, out_ns);
}
static void do_dispatch(const SlimeGpuDispatch *d, uint64_t *out_fence, uint64_t *out_ns) {
    VkPipeSlot *ps = find_pipe(d->pipe_id); if (!ps) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "unknown pipeline id"); return; }
    VkDescriptorSet dset = VK_NULL_HANDLE; VkCommandBuffer cmd = VK_NULL_HANDLE; VkQueryPool qp = VK_NULL_HANDLE;
    VkDescriptorSetAllocateInfo dsai = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, .descriptorPool = g_dpool, .descriptorSetCount = 1, .pSetLayouts = &ps->dsl };
    if (vkAllocateDescriptorSets(g_dev, &dsai, &dset) != VK_SUCCESS) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "vkAllocateDescriptorSets failed"); return; }
    VkDescriptorBufferInfo dbis[SLIME_GPU_MAX_DISPATCH_BUFS]; VkDescriptorImageInfo diis[SLIME_GPU_MAX_DISPATCH_BUFS];
    VkWriteDescriptorSet writes[SLIME_GPU_MAX_DISPATCH_BUFS]; VkTexSlot *used_tex[SLIME_GPU_MAX_DISPATCH_BUFS]; uint32_t nw = 0, bi = 0, ti = 0, nt = 0;
    for (uint32_t i = 0; i < ps->num_bindings; i++) {
        if (ps->binding_types[i] == VK_DESCRIPTOR_TYPE_STORAGE_IMAGE) {
            VkTexSlot *ts = (ti < d->ntexs) ? find_tex(d->tex_ids[ti++]) : NULL; if (!ts) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid texture binding"); goto fail; }
            diis[i] = (VkDescriptorImageInfo){ .imageView = ts->view, .imageLayout = VK_IMAGE_LAYOUT_GENERAL };
            writes[nw++] = (VkWriteDescriptorSet){ .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = dset, .dstBinding = i, .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, .pImageInfo = &diis[i] }; used_tex[nt++] = ts;
        } else if (bi < d->nbufs) {
            VkBufSlot *bs = find_buf(d->buf_ids[bi]); uint64_t off = d->buf_offs[bi++]; if (!bs || off > bs->bytes) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid buffer binding"); goto fail; }
            dbis[i] = (off == bs->bytes) ? (VkDescriptorBufferInfo){ g_zero_buf.buf, 0, g_zero_buf.bytes } : (VkDescriptorBufferInfo){ bs->buf, off, bs->bytes - off };
            writes[nw++] = (VkWriteDescriptorSet){ .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = dset, .dstBinding = i, .descriptorCount = 1, .descriptorType = ps->binding_types[i], .pBufferInfo = &dbis[i] };
        }
    }
    if (nw) vkUpdateDescriptorSets(g_dev, nw, writes, 0, NULL);
    for (uint32_t i = 0; i < d->nwaits; i++) { VkFenceSlot *fs = find_fence(d->wait_fences[i]); if (fs && !vk_complete_fence(fs, "vkWaitForFences failed on dependency fence")) goto fail; }
    if (!vk_begin_cmd(&cmd)) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "command buffer begin failed"); goto fail; }
    for (uint32_t i = 0; i < nt; i++) if (!used_tex[i]->in_general) { vk_img_barrier(cmd, used_tex[i]->img, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_GENERAL, 0, VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT); used_tex[i]->in_general = 1; }
    if (g_has_timestamps) { VkQueryPoolCreateInfo qpci = { .sType = VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = 2 }; if (vkCreateQueryPool(g_dev, &qpci, NULL, &qp) == VK_SUCCESS) { vkCmdResetQueryPool(cmd, qp, 0, 2); vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, qp, 0); } }
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, ps->pipeline); vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, ps->layout, 0, 1, &dset, 0, NULL);
    if (d->indirect) { VkBufSlot *ab = find_buf((uint32_t)d->g0); if (!ab || d->g1 > ab->bytes || ab->bytes - d->g1 < 12) { vkEndCommandBuffer(cmd); slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid indirect args buffer"); goto fail; } vkCmdDispatchIndirect(cmd, ab->buf, d->g1); }
    else vkCmdDispatch(cmd, (uint32_t)d->g0, (uint32_t)d->g1, (uint32_t)d->g2);
    if (qp) vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, qp, 1);
    if (vkEndCommandBuffer(cmd) != VK_SUCCESS) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "vkEndCommandBuffer failed"); goto fail; }
    submit_vk_cmd(cmd, dset, qp, d->qidx, d->async_mode, out_fence, out_ns); return;
fail:
    vk_discard_cmd(VK_NULL_HANDLE, cmd, qp, dset);
}
static void do_math_mode(const char *m) {
    int mode = 0; if (!slime_gpu_parse_math_mode(m, &mode)) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "MATH_MODE must be default, strict, safe, or fast"); return; }
    if (mode == 3) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "Vulkan runtime executes precompiled SPIR-V; MATH_MODE fast requires offline compilation"); return; }
    g_math_mode = mode; if (!g_rt_inproc) { printf("OK {\"math_mode\":\"%s\"}\n", m); fflush(stdout); }
}
static void do_create_tex(uint32_t id, uint32_t w, uint32_t h, const char *fmt_s) {
    static const VkFormat fmts[5] = { VK_FORMAT_R32_UINT, VK_FORMAT_R32_SINT, VK_FORMAT_R32_SFLOAT, VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_R32G32B32A32_SFLOAT };
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); return; }
    uint32_t bpp = 0; int fc = slime_gpu_parse_tex_fmt_code(fmt_s, &bpp);
    if (fc < 0 || !w || !h) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "unsupported texture format or zero size"); return; }
    int slot; SLIME_GPU_FIND_FREE(g_texs, SLIME_GPU_MAX_TEXTURES, alive, slot); if (slot < 0) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "texture table full"); return; }
    VkTexSlot t = { .alive = 1, .id = id, .w = w, .h = h, .bpp = bpp, .fmt = fmts[fc] };
    if (!vk_create_img2d(w, h, fmts[fc], VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT, &t.img, &t.mem, &t.view)) { vk_destroy_tex_slot(&t); slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "image allocation failed"); return; }
    g_texs[slot] = t; if (!g_rt_inproc) { puts("OK texture_created"); fflush(stdout); }
}
static void do_read_tex(uint32_t id, uint8_t *dst, uint64_t cap, uint64_t *out_len) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); return; }
    VkTexSlot *t = find_tex(id); if (!t) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown texture id"); return; }
    uint64_t bytes = 0; if (!slime_gpu_check_tex_bytes(t->w, t->h, t->bpp, &bytes)) { slime_gpu_reply_err(SLIME_GPU_ERR_OOM, "texture byte size overflow"); return; }
    if (!slime_gpu_check_out_buf(bytes, dst, cap, out_len)) return;
    VkBufSlot stage = {0}; VkCommandBuffer cmd = VK_NULL_HANDLE; VkFence fence = VK_NULL_HANDLE; VkFenceCreateInfo fci = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
    if (!vk_create_host_buf(bytes, &stage, NULL) || !vk_begin_cmd(&cmd) || vkCreateFence(g_dev, &fci, NULL, &fence) != VK_SUCCESS) { vk_discard_cmd(fence, cmd, VK_NULL_HANDLE, VK_NULL_HANDLE); vk_destroy_buf_slot(&stage); slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "READ_TEX setup failed"); return; }
    vk_img_barrier(cmd, t->img, t->in_general ? VK_IMAGE_LAYOUT_GENERAL : VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_ACCESS_SHADER_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT);
    VkBufferImageCopy reg = { .imageSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 }, .imageExtent = { t->w, t->h, 1 } };
    vkCmdCopyImageToBuffer(cmd, t->img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, stage.buf, 1, &reg);
    vk_img_barrier(cmd, t->img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL, VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT);
    t->in_general = 1; vkEndCommandBuffer(cmd); VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd };
    if (vkQueueSubmit(g_queues[0], 1, &si, fence) != VK_SUCCESS || vkWaitForFences(g_dev, 1, &fence, VK_TRUE, UINT64_MAX) != VK_SUCCESS) slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "READ_TEX submit/wait failed");
    else if (g_rt_inproc) memcpy(dst, stage.mapped, (size_t)bytes);
    else { printf("OK %" PRIu64 "\n", bytes); fwrite(stage.mapped, 1, (size_t)bytes, stdout); fflush(stdout); }
    vk_discard_cmd(fence, cmd, VK_NULL_HANDLE, VK_NULL_HANDLE); vk_destroy_buf_slot(&stage);
}
static void do_render_quad(uint32_t w, uint32_t h, const char *vs, const char *fs, const uint32_t *spv, uint32_t spv_len, uint8_t *dst, uint64_t cap, uint64_t *out_len) {
    if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); return; }
    if (!g_has_graphics) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "Vulkan queue family does not support graphics RENDER_QUAD"); return; }
    uint64_t bytes = 0; if (!slime_gpu_check_tex_bytes(w, h, 4u, &bytes)) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "RENDER_QUAD dimensions invalid"); return; }
    if (!slime_gpu_check_out_buf(bytes, dst, cap, out_len)) return;
    if (!vs || !fs || !spv || !spv_len || (spv_len % 4u)) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "invalid RENDER_QUAD SPIR-V payload"); return; }
    if ((g_math_mode == 1 || g_math_mode == 2) && spirv_has_fast_math(spv, (size_t)(spv_len / 4u))) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "SPIR-V FPFastMathMode rejected under strict/safe MATH_MODE"); return; }
    VkShaderModule mod = VK_NULL_HANDLE; VkRenderPass rp = VK_NULL_HANDLE; VkPipelineLayout playout = VK_NULL_HANDLE; VkPipeline pipe = VK_NULL_HANDLE;
    VkTexSlot rt = {0}; VkFramebuffer fb = VK_NULL_HANDLE; VkBufSlot stage = {0}; VkCommandBuffer cmd = VK_NULL_HANDLE; VkFence fence = VK_NULL_HANDLE;
    const char *ec = SLIME_GPU_ERR_SHADER, *em = "vkCreateShaderModule rejected SPIR-V";
    VkShaderModuleCreateInfo smci = { .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = spv_len, .pCode = spv };
    if (vkCreateShaderModule(g_dev, &smci, NULL, &mod) != VK_SUCCESS) goto fail;
    VkAttachmentDescription att = { .format = VK_FORMAT_R8G8B8A8_UNORM, .samples = VK_SAMPLE_COUNT_1_BIT, .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE, .stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE, .stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE, .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED, .finalLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL };
    VkAttachmentReference cref = { 0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL }; VkSubpassDescription sub = { .pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS, .colorAttachmentCount = 1, .pColorAttachments = &cref };
    VkSubpassDependency dep = { 0, VK_SUBPASS_EXTERNAL, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT, 0 };
    VkRenderPassCreateInfo rpci = { .sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO, .attachmentCount = 1, .pAttachments = &att, .subpassCount = 1, .pSubpasses = &sub, .dependencyCount = 1, .pDependencies = &dep };
    VkPipelineLayoutCreateInfo plci = { .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO }; ec = SLIME_GPU_ERR_OOM; em = "render pass/layout alloc failed";
    if (vkCreateRenderPass(g_dev, &rpci, NULL, &rp) != VK_SUCCESS || vkCreatePipelineLayout(g_dev, &plci, NULL, &playout) != VK_SUCCESS) goto fail;
    VkPipelineShaderStageCreateInfo stg[2] = { { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_VERTEX_BIT, .module = mod, .pName = vs }, { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_FRAGMENT_BIT, .module = mod, .pName = fs } };
    VkPipelineVertexInputStateCreateInfo vi = { .sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO };
    VkPipelineInputAssemblyStateCreateInfo ia = { .sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP };
    VkViewport vp = { 0, 0, (float)w, (float)h, 0, 1 }; VkRect2D sc = { { 0, 0 }, { w, h } };
    VkPipelineViewportStateCreateInfo vps = { .sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, .viewportCount = 1, .pViewports = &vp, .scissorCount = 1, .pScissors = &sc };
    VkPipelineRasterizationStateCreateInfo rs = { .sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .polygonMode = VK_POLYGON_MODE_FILL, .cullMode = VK_CULL_MODE_NONE, .frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE, .lineWidth = 1.0f };
    VkPipelineMultisampleStateCreateInfo ms = { .sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO, .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT };
    VkPipelineColorBlendAttachmentState cba = { .colorWriteMask = VK_COLOR_COMPONENT_R_BIT | VK_COLOR_COMPONENT_G_BIT | VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT };
    VkPipelineColorBlendStateCreateInfo cbs = { .sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 1, .pAttachments = &cba };
    VkGraphicsPipelineCreateInfo gpci = { .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, .stageCount = 2, .pStages = stg, .pVertexInputState = &vi, .pInputAssemblyState = &ia, .pViewportState = &vps, .pRasterizationState = &rs, .pMultisampleState = &ms, .pColorBlendState = &cbs, .layout = playout, .renderPass = rp };
    ec = SLIME_GPU_ERR_SHADER; em = "vkCreateGraphicsPipelines failed"; if (vkCreateGraphicsPipelines(g_dev, VK_NULL_HANDLE, 1, &gpci, NULL, &pipe) != VK_SUCCESS) goto fail;
    ec = SLIME_GPU_ERR_OOM; em = "render target alloc failed";
    if (!vk_create_img2d(w, h, VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT, &rt.img, &rt.mem, &rt.view)) goto fail;
    VkFramebufferCreateInfo fbci = { .sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO, .renderPass = rp, .attachmentCount = 1, .pAttachments = &rt.view, .width = w, .height = h, .layers = 1 };
    if (vkCreateFramebuffer(g_dev, &fbci, NULL, &fb) != VK_SUCCESS || !vk_create_host_buf(bytes, &stage, &em)) goto fail;
    VkFenceCreateInfo fci = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO }; ec = SLIME_GPU_ERR_QUEUE_FAULT; em = "RENDER_QUAD submit/wait failed";
    if (!vk_begin_cmd(&cmd) || vkCreateFence(g_dev, &fci, NULL, &fence) != VK_SUCCESS) goto fail;
    VkClearValue clr = { .color = { { 0.0f, 0.0f, 0.0f, 1.0f } } };
    VkRenderPassBeginInfo rbi = { .sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, .renderPass = rp, .framebuffer = fb, .renderArea = { { 0, 0 }, { w, h } }, .clearValueCount = 1, .pClearValues = &clr };
    vkCmdBeginRenderPass(cmd, &rbi, VK_SUBPASS_CONTENTS_INLINE); vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe); vkCmdDraw(cmd, 4, 1, 0, 0); vkCmdEndRenderPass(cmd);
    VkBufferImageCopy reg = { .imageSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 }, .imageExtent = { w, h, 1 } }; vkCmdCopyImageToBuffer(cmd, rt.img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, stage.buf, 1, &reg);
    VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd };
    if (vkEndCommandBuffer(cmd) != VK_SUCCESS || vkQueueSubmit(g_queues[0], 1, &si, fence) != VK_SUCCESS || vkWaitForFences(g_dev, 1, &fence, VK_TRUE, UINT64_MAX) != VK_SUCCESS) goto fail;
    if (g_rt_inproc) memcpy(dst, stage.mapped, (size_t)bytes); else { printf("OK %" PRIu64 "\n", bytes); fwrite(stage.mapped, 1, (size_t)bytes, stdout); fflush(stdout); }
    goto done;
fail:
    slime_gpu_reply_err(ec, em);
done:
    vk_discard_cmd(fence, cmd, VK_NULL_HANDLE, VK_NULL_HANDLE); vk_destroy_buf_slot(&stage);
    if (fb) vkDestroyFramebuffer(g_dev, fb, NULL); vk_destroy_tex_slot(&rt);
    if (pipe) vkDestroyPipeline(g_dev, pipe, NULL); if (playout) vkDestroyPipelineLayout(g_dev, playout, NULL); if (rp) vkDestroyRenderPass(g_dev, rp, NULL); if (mod) vkDestroyShaderModule(g_dev, mod, NULL);
}
#ifdef SLIME_GPU_LIB
static uint32_t *copy_spv_aligned(const uint8_t *src, uint32_t slen) {
    if (!src || !slen || (slen % 4u)) return NULL;
    uint32_t *buf = (uint32_t *)malloc(slen); if (buf) memcpy(buf, src, slen); return buf;
}
SLIME_GPU_EXPORT int slime_gpu_inproc_init(char *probe, size_t pcap, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); g_rt_probe_buf = probe; g_rt_probe_cap = pcap; shutdown_vulkan(); if (!init_vulkan()) { shutdown_vulkan(); slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no Vulkan 1.2 compute device available"); } else handle_probe(); g_rt_probe_buf = NULL; g_rt_probe_cap = 0; return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT void slime_gpu_inproc_shutdown(void) { shutdown_vulkan(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_math_mode(const char *m, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_math_mode(m); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_fault(const char *m, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); slime_gpu_apply_fault(m, &g_inject_fault, &g_device_lost); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_recover(uint64_t *ep, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); destroy_all_resources(); g_device_lost = 0; g_inject_fault = 0; g_epoch++; if (ep) *ep = g_epoch; return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_alloc(uint32_t id, uint64_t b, uint32_t u, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_alloc(id, b, u); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_free(uint32_t id, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_free(id); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_write(uint32_t id, uint64_t off, const uint8_t *src, uint64_t len, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); if (g_device_lost) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); else { VkBufSlot *b = find_buf(id); if (!b || off > b->bytes || len > b->bytes - off || (len && !src)) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid WRITE buffer/range"); else if (len) memcpy((uint8_t *)b->mapped + off, src, (size_t)len); } return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_read(uint32_t id, uint64_t off, uint8_t *dst, uint64_t len, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); if (g_device_lost) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); else { VkBufSlot *b = find_buf(id); if (!b || off > b->bytes || len > b->bytes - off || (len && !dst)) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "invalid READ buffer/range"); else if (len) memcpy(dst, (const uint8_t *)b->mapped + off, (size_t)len); } return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_compile(uint32_t pid, uint32_t tx, uint32_t ty, uint32_t tz, const char *en, const uint8_t *src, uint32_t slen, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); uint32_t *al = copy_spv_aligned(src, slen); do_compile(pid, tx, ty, tz, en, al, al ? slen : 0); free(al); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_dispatch(const SlimeGpuInprocDispatch *in, uint64_t *f, uint64_t *ns, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); if (g_device_lost) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); else if (g_inject_fault) { g_inject_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected Vulkan queue fault"); } else { SlimeGpuDispatch d; if (slime_gpu_fill_dispatch(in, g_num_queues, SLIME_GPU_MAX_DISPATCH_BUFS, SLIME_GPU_MAX_DISPATCH_TEXS, &d)) do_dispatch(&d, f, ns); } return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_copy(uint32_t q, int a, uint32_t di, uint64_t doff, uint32_t si, uint64_t soff, uint64_t len, const uint64_t *w, uint32_t nw, uint64_t *f, uint64_t *ns, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_copy(q, a, di, doff, si, soff, len, w, nw, f, ns); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_poll(uint64_t f, int *dn, uint64_t *ns, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); VkFenceSlot *fs = g_device_lost ? NULL : find_fence(f); if (g_device_lost) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); else if (!fs) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); else { if (!fs->completed && vkGetFenceStatus(g_dev, fs->fence) == VK_SUCCESS) { fs->gpu_ns = read_qpool_ns(fs); fs->completed = 1; } if (dn) *dn = fs->completed; if (ns) *ns = fs->completed ? fs->gpu_ns : 0; } return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_wait(uint64_t f, uint64_t *ns, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); VkFenceSlot *fs = g_device_lost ? NULL : find_fence(f); if (g_device_lost) slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); else if (!fs) slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); else if (vk_complete_fence(fs, "vkWaitForFences failed") && ns) *ns = fs->gpu_ns; return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_create_tex(uint32_t id, uint32_t w, uint32_t h, const char *fmt, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_create_tex(id, w, h, fmt); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_read_tex(uint32_t id, uint8_t *dst, uint64_t cap, uint64_t *ol, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); do_read_tex(id, dst, cap, ol); return slime_gpu_end_inproc(); }
SLIME_GPU_EXPORT int slime_gpu_inproc_render_quad(uint32_t w, uint32_t h, const char *vs, const char *fs, const uint8_t *src, uint32_t slen, uint8_t *dst, uint64_t cap, uint64_t *ol, char *err, size_t ecap) { slime_gpu_begin_inproc(err, ecap); uint32_t *al = copy_spv_aligned(src, slen); do_render_quad(w, h, vs, fs, al, al ? slen : 0, dst, cap, ol); free(al); return slime_gpu_end_inproc(); }
#else
int main(void) {
    if (!init_vulkan()) { slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "no Vulkan 1.2 compute device available"); return 2; }
    char line[SLIME_GPU_CMD_LINE_CAP], cmd[64]; int rc;
    while ((rc = slime_gpu_read_cmd(line, sizeof(line), cmd)) != 0) {
        if (rc < 0) continue;
        if (strcmp(cmd, "QUIT") == 0) { shutdown_vulkan(); puts("OK bye"); fflush(stdout); return 0; }
        if (strcmp(cmd, "PROBE") == 0) { handle_probe(); continue; }
        if (strcmp(cmd, "MATH_MODE") == 0) { char m[32] = {0}; if (sscanf(line, "%*s %31s", m) != 1) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad MATH_MODE syntax"); else do_math_mode(m); continue; }
        if (strcmp(cmd, "FAULT") == 0) { slime_gpu_handle_fault(line, &g_inject_fault, &g_device_lost); continue; }
        if (strcmp(cmd, "RECOVER") == 0) { destroy_all_resources(); g_device_lost = 0; g_inject_fault = 0; g_epoch++; printf("OK {\"epoch\":%" PRIu64 "}\n", g_epoch); fflush(stdout); continue; }
        if (g_device_lost) { slime_gpu_reply_err(SLIME_GPU_ERR_DEVICE_LOST, "Vulkan device epoch is lost; call RECOVER"); continue; }
        if (strcmp(cmd, "ALLOC") == 0) { uint32_t id = 0, u = 0; uint64_t b = 0; if (sscanf(line, "%*s %u %" SCNu64 " %u", &id, &b, &u) != 3) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad ALLOC syntax"); else do_alloc(id, b, u); continue; }
        if (strcmp(cmd, "FREE") == 0) { uint32_t id = 0; sscanf(line, "%*s %u", &id); do_free(id); continue; }
        if (strcmp(cmd, "WRITE") == 0 || strcmp(cmd, "READ") == 0) {
            int w = (cmd[0] == 'W'); uint32_t id = 0; uint64_t off = 0, len = 0;
            if (sscanf(line, "%*s %u %" SCNu64 " %" SCNu64, &id, &off, &len) != 3) { slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, w ? "bad WRITE syntax" : "bad READ syntax"); continue; }
            uint8_t *tmp = w ? slime_gpu_read_bytes((size_t)len) : NULL; if (w && len && !tmp) { slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "short WRITE payload"); continue; }
            VkBufSlot *b = find_buf(id); if (!b || off > b->bytes || len > b->bytes - off) { free(tmp); slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, w ? "invalid WRITE buffer/range" : "invalid READ buffer/range"); continue; }
            if (w) { if (len) memcpy((uint8_t *)b->mapped + off, tmp, (size_t)len); free(tmp); puts("OK written"); } else { printf("OK %" PRIu64 "\n", len); if (len) fwrite((const uint8_t *)b->mapped + off, 1, (size_t)len, stdout); }
            fflush(stdout); continue;
        }
        if (strcmp(cmd, "CREATE_TEX") == 0) { uint32_t id = 0, w = 0, h = 0; char fmt_s[32] = {0}; if (sscanf(line, "%*s %u %u %u %31s", &id, &w, &h, fmt_s) != 4) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad CREATE_TEX syntax"); else do_create_tex(id, w, h, fmt_s); continue; }
        if (strcmp(cmd, "READ_TEX") == 0) { uint32_t id = 0; sscanf(line, "%*s %u", &id); do_read_tex(id, NULL, 0, NULL); continue; }
        if (strcmp(cmd, "RENDER_QUAD") == 0) { uint32_t w = 0, h = 0, vl = 0, fl = 0, sl = 0; if (sscanf(line, "%*s %u %u %u %u %u", &w, &h, &vl, &fl, &sl) != 5 || !w || !h) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad RENDER_QUAD syntax"); else { char *vs = slime_gpu_read_cstr(vl), *fs = slime_gpu_read_cstr(fl); uint32_t *spv = (uint32_t *)slime_gpu_read_bytes(sl); do_render_quad(w, h, vs, fs, spv, sl, NULL, 0, NULL); free(vs); free(fs); free(spv); } continue; }
        if (strcmp(cmd, "COMPILE") == 0) { uint32_t id = 0, tx = 1, ty = 1, tz = 1, el = 0, sl = 0; if (sscanf(line, "%*s %u %u %u %u %u %u", &id, &tx, &ty, &tz, &el, &sl) != 6) slime_gpu_reply_err(SLIME_GPU_ERR_SHADER, "bad COMPILE syntax"); else { char *en = slime_gpu_read_cstr(el); uint32_t *spv = (uint32_t *)slime_gpu_read_bytes(sl); do_compile(id, tx, ty, tz, en, spv, sl); free(en); free(spv); } continue; }
        if (strcmp(cmd, "COPY") == 0) { char *p = line + strlen(cmd); uint32_t q = (uint32_t)strtoul(p, &p, 10); int am = (int)strtol(p, &p, 10); uint32_t di = (uint32_t)strtoul(p, &p, 10); uint64_t dof = strtoull(p, &p, 10); uint32_t si = (uint32_t)strtoul(p, &p, 10); uint64_t sof = strtoull(p, &p, 10), len = strtoull(p, &p, 10); uint32_t nw = (uint32_t)strtoul(p, &p, 10); uint64_t wf[SLIME_GPU_MAX_DISPATCH_WAITS]; for (uint32_t i = 0; i < nw && i < SLIME_GPU_MAX_DISPATCH_WAITS; i++) wf[i] = strtoull(p, &p, 10); do_copy(q, am, di, dof, si, sof, len, wf, nw, NULL, NULL); continue; }
        if (strcmp(cmd, "DISPATCH") == 0) { if (g_inject_fault) { g_inject_fault = 0; slime_gpu_reply_err(SLIME_GPU_ERR_QUEUE_FAULT, "injected Vulkan queue fault"); continue; } SlimeGpuDispatch d; if (slime_gpu_parse_dispatch(line + strlen(cmd), g_num_queues, SLIME_GPU_MAX_DISPATCH_BUFS, SLIME_GPU_MAX_DISPATCH_TEXS, &d)) do_dispatch(&d, NULL, NULL); continue; }
        if (strcmp(cmd, "POLL") == 0 || strcmp(cmd, "WAIT") == 0) {
            uint64_t f = 0; sscanf(line, "%*s %" SCNu64, &f); VkFenceSlot *fs = find_fence(f); if (!fs) { slime_gpu_reply_err(SLIME_GPU_ERR_STALE_HANDLE, "unknown fence"); continue; }
            if (cmd[0] == 'P') { if (!fs->completed && vkGetFenceStatus(g_dev, fs->fence) == VK_SUCCESS) { fs->gpu_ns = read_qpool_ns(fs); fs->completed = 1; } if (fs->completed) printf("OK {\"done\":true,\"gpu_ns\":%" PRIu64 "}\n", fs->gpu_ns); else puts("OK {\"done\":false}"); }
            else { if (!vk_complete_fence(fs, "vkWaitForFences failed")) continue; printf("OK {\"fence\":%" PRIu64 ",\"gpu_ns\":%" PRIu64 "}\n", f, fs->gpu_ns); }
            fflush(stdout); continue;
        }
        slime_gpu_reply_err(SLIME_GPU_ERR_UNSUPPORTED, "command unsupported on Vulkan runtime");
    }
    return 0;
}
#endif
#endif
