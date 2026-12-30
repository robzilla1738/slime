/*
 * Portable Vulkan 1.3 exactness & benchmark harness for Slime M01.
 *
 * Works unchanged on physical NVIDIA, AMD, Intel, Qualcomm (Adreno), and ARM (Mali)
 * Vulkan drivers, plus Mesa Lavapipe (`CPU`) for Linux CI smoke verification.
 * Consumes Slime-emitted `.spv` binaries from `emit_m01_suite`.
 *
 * Build:
 *   cc -std=c11 -O2 -Wall -Wextra -Werror -ffp-contract=off -fno-fast-math \
 *      -Iruntime/tests/gpu runtime/tests/gpu/exhaustive_vulkan.c -lvulkan -lm \
 *      -o target/m01_exhaustive_vulkan
 */
#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "exact_oracle.h"

#if __has_include(<vulkan/vulkan.h>)
#include <vulkan/vulkan.h>
#define HAS_VULKAN 1
#else
#define HAS_VULKAN 0
#endif

#if !HAS_VULKAN
int main(void) {
    fprintf(stderr, "E_GPU_UNSUPPORTED: Vulkan headers unavailable on this host\n");
    return 77;
}
#else

static uint8_t *read_file(const char *path, size_t *out_len) {
    FILE *f = fopen(path, "rb");
    if (!f) { fprintf(stderr, "ERROR open %s\n", path); exit(2); }
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    uint8_t *buf = malloc((size_t)sz);
    if (!buf || fread(buf, 1, (size_t)sz, f) != (size_t)sz) {
        fprintf(stderr, "ERROR read %s\n", path);
        exit(2);
    }
    fclose(f);
    *out_len = (size_t)sz;
    return buf;
}

static uint32_t find_mem(VkPhysicalDevice phys, uint32_t bits, VkMemoryPropertyFlags flags) {
    VkPhysicalDeviceMemoryProperties mp;
    vkGetPhysicalDeviceMemoryProperties(phys, &mp);
    for (uint32_t i = 0; i < mp.memoryTypeCount; i++) {
        if ((bits & (1u << i)) && (mp.memoryTypes[i].propertyFlags & flags) == flags) return i;
    }
    fprintf(stderr, "ERROR no matching Vulkan memory type\n");
    exit(2);
}

static const char *dev_type_str(VkPhysicalDeviceType t) {
    switch (t) {
        case VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU: return "DISCRETE_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU: return "INTEGRATED_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU: return "VIRTUAL_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_CPU: return "CPU";
        default: return "OTHER";
    }
}

static uint32_t next_strat(uint64_t idx, uint32_t slot) {
    uint64_t x = idx * 3ull + slot + 0x511ae010ull;
    x += 0x9e3779b97f4a7c15ull;
    x = (x ^ (x >> 30u)) * 0xbf58476d1ce4e5b9ull;
    x = (x ^ (x >> 27u)) * 0x94d049bb133111ebull;
    x ^= (x >> 31u);
    uint32_t sign = (uint32_t)(x >> 63u) << 31u;
    uint32_t b = (uint32_t)(x & 7u);
    if (b < 4u) return sign | ((97u + (uint32_t)((x >> 8u) % 60u)) << 23u) | ((uint32_t)(x >> 16u) & 0x7fffffu);
    if (b == 4u) return sign | ((1u + (uint32_t)((x >> 8u) % 254u)) << 23u) | ((uint32_t)(x >> 16u) & 0x7fffffu);
    if (b == 5u) return sign | ((uint32_t)(x >> 16u) & 0x7fffffu);
    if (b == 6u) {
        uint32_t e = ((x >> 8u) % 3u) == 0u ? 1u : (((x >> 8u) % 3u) == 1u ? 127u : 254u);
        return sign | (e << 23u) | ((uint32_t)(x >> 16u) & 0x7fffffu);
    }
    static const uint32_t spec[8] = {0u, 0x80000000u, 0x7f800000u, 0xff800000u, 0x7fc00000u, 0x7fc01234u, 0x00800000u, 0x007fffffu};
    return spec[(x >> 8u) & 7u];
}

typedef struct Buf {
    VkBuffer buf;
    VkDeviceMemory mem;
    void *ptr;
} Buf;

static Buf make_buf(VkDevice dev, VkPhysicalDevice phys, VkDeviceSize sz) {
    Buf b = {0};
    VkBufferCreateInfo bi = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = sz,
        .usage = VK_BUFFER_USAGE_STORAGE_BUFFER_BIT,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE,
    };
    if (vkCreateBuffer(dev, &bi, NULL, &b.buf) != VK_SUCCESS) exit(2);
    VkMemoryRequirements mr;
    vkGetBufferMemoryRequirements(dev, b.buf, &mr);
    VkMemoryAllocateInfo ai = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = mr.size,
        .memoryTypeIndex = find_mem(phys, mr.memoryTypeBits,
            VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT),
    };
    if (vkAllocateMemory(dev, &ai, NULL, &b.mem) != VK_SUCCESS) exit(2);
    if (vkBindBufferMemory(dev, b.buf, b.mem, 0) != VK_SUCCESS) exit(2);
    if (vkMapMemory(dev, b.mem, 0, sz, 0, &b.ptr) != VK_SUCCESS) exit(2);
    return b;
}

static void free_buf(VkDevice dev, Buf *b) {
    vkUnmapMemory(dev, b->mem);
    vkDestroyBuffer(dev, b->buf, NULL);
    vkFreeMemory(dev, b->mem, NULL);
}

static uint64_t fnv1a64_canonical(const uint32_t *arr, uint32_t n) {
    uint64_t h = 0xcbf29ce484222325ull;
    for (uint32_t i = 0; i < n; i++) {
        uint32_t u = sm01_is_nan(arr[i]) ? 0x7fc00000u : arr[i];
        h ^= (uint64_t)u;
        h *= 0x100000001b3ull;
    }
    return h;
}

static double now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec / 1e6;
}

int main(int argc, char **argv) {
    const char *fx_dir = (argc > 1) ? argv[1] : "target/m01-fixtures";
    uint32_t N = (argc > 2) ? (uint32_t)strtoul(argv[2], NULL, 10) : 65536u;
    if (N < 64u) N = 64u;
    N &= ~63u;

    VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "slime-m01", .apiVersion = VK_API_VERSION_1_3 };
    VkInstanceCreateInfo ici = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app };
    VkInstance inst;
    if (vkCreateInstance(&ici, NULL, &inst) != VK_SUCCESS) {
        fprintf(stderr, "E_GPU_UNSUPPORTED: vkCreateInstance failed\n");
        return 77;
    }
    uint32_t ndev = 0;
    vkEnumeratePhysicalDevices(inst, &ndev, NULL);
    if (ndev == 0) { fprintf(stderr, "E_GPU_UNSUPPORTED: no Vulkan devices\n"); return 77; }
    VkPhysicalDevice *devs = calloc(ndev, sizeof(VkPhysicalDevice));
    vkEnumeratePhysicalDevices(inst, &ndev, devs);
    VkPhysicalDevice phys = devs[0];
    free(devs);

    VkPhysicalDeviceProperties props;
    vkGetPhysicalDeviceProperties(phys, &props);
    printf("# Device: %s (vendor=0x%04x device=0x%04x class=%s api=%u.%u.%u)\n",
           props.deviceName, props.vendorID, props.deviceID, dev_type_str(props.deviceType),
           VK_VERSION_MAJOR(props.apiVersion), VK_VERSION_MINOR(props.apiVersion), VK_VERSION_PATCH(props.apiVersion));

    uint32_t nqf = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(phys, &nqf, NULL);
    VkQueueFamilyProperties *qfs = calloc(nqf, sizeof(VkQueueFamilyProperties));
    vkGetPhysicalDeviceQueueFamilyProperties(phys, &nqf, qfs);
    uint32_t qfam = 0;
    for (uint32_t i = 0; i < nqf; i++) {
        if (qfs[i].queueFlags & VK_QUEUE_COMPUTE_BIT) { qfam = i; break; }
    }
    free(qfs);

    float prio = 1.0f;
    VkDeviceQueueCreateInfo qci = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = qfam, .queueCount = 1, .pQueuePriorities = &prio };
    VkDeviceCreateInfo dci = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .queueCreateInfoCount = 1, .pQueueCreateInfos = &qci };
    VkDevice dev;
    if (vkCreateDevice(phys, &dci, NULL, &dev) != VK_SUCCESS) exit(2);
    VkQueue queue;
    vkGetDeviceQueue(dev, qfam, 0, &queue);

    VkCommandPoolCreateInfo cpci = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = qfam, .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT };
    VkCommandPool pool;
    if (vkCreateCommandPool(dev, &cpci, NULL, &pool) != VK_SUCCESS) exit(2);
    VkCommandBufferAllocateInfo cbai = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1 };
    VkCommandBuffer cb;
    if (vkAllocateCommandBuffers(dev, &cbai, &cb) != VK_SUCCESS) exit(2);

    VkDeviceSize bytes = (VkDeviceSize)N * 4u;
    Buf ba = make_buf(dev, phys, bytes), bb = make_buf(dev, phys, bytes), bc = make_buf(dev, phys, bytes), bo = make_buf(dev, phys, bytes);
    uint32_t *pa = ba.ptr, *pb = bb.ptr, *pc = bc.ptr;
    for (uint32_t i = 0; i < N; i++) {
        pa[i] = next_strat(i, 0);
        pb[i] = next_strat(i, 1);
        pc[i] = next_strat(i, 2);
    }

    static const struct { const char *name; int arity; int is_trans; } suite[] = {
        {"k01_add", 2, 0}, {"k02_sub", 2, 0}, {"k03_mul", 2, 0}, {"k04_div", 2, 0},
        {"k05_sqrt", 1, 0}, {"k06_fma", 3, 0}, {"k07_lt", 2, 0},
        {"k19_inv_sqrt", 1, 1}, {"k20_hypot", 2, 1}, {"k21_exp", 1, 1}, {"k22_exp2", 1, 1},
        {"k23_log", 1, 1}, {"k24_log2", 1, 1}, {"k25_sin", 1, 1}, {"k26_cos", 1, 1},
        {"k27_tan", 1, 1}, {"k28_atan", 1, 1}, {"k29_atan2", 2, 1}, {"k30_pow", 2, 1},
        {"ex_asin", 1, 1}, {"ex_acos", 1, 1},
    };
    const int nsuite = (int)(sizeof(suite) / sizeof(suite[0]));
    const uint32_t n_trans = N < 4096u ? N : 4096u;
    int failed = 0;
    for (int k = 0; k < nsuite; k++) {
        const uint32_t count = suite[k].is_trans ? n_trans : N;
        const int nbind = suite[k].arity + 1;
        VkDescriptorSetLayoutBinding bindings[4];
        for (int b = 0; b < nbind; b++) {
            bindings[b] = (VkDescriptorSetLayoutBinding){
                .binding = (uint32_t)b,
                .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                .descriptorCount = 1,
                .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT,
            };
        }
        VkDescriptorSetLayoutCreateInfo dslci = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = (uint32_t)nbind, .pBindings = bindings };
        VkDescriptorSetLayout dsl;
        if (vkCreateDescriptorSetLayout(dev, &dslci, NULL, &dsl) != VK_SUCCESS) exit(2);
        VkPipelineLayoutCreateInfo plci = { .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 1, .pSetLayouts = &dsl };
        VkPipelineLayout pl;
        if (vkCreatePipelineLayout(dev, &plci, NULL, &pl) != VK_SUCCESS) exit(2);
        VkDescriptorPoolSize ps = { .type = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = (uint32_t)nbind };
        VkDescriptorPoolCreateInfo dpci = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = 1, .poolSizeCount = 1, .pPoolSizes = &ps };
        VkDescriptorPool dp;
        if (vkCreateDescriptorPool(dev, &dpci, NULL, &dp) != VK_SUCCESS) exit(2);
        VkDescriptorSetAllocateInfo dsai = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, .descriptorPool = dp, .descriptorSetCount = 1, .pSetLayouts = &dsl };
        VkDescriptorSet ds;
        if (vkAllocateDescriptorSets(dev, &dsai, &ds) != VK_SUCCESS) exit(2);
        VkDescriptorBufferInfo dbis[4] = {
            { .buffer = ba.buf, .offset = 0, .range = bytes },
            { .buffer = (suite[k].arity >= 2 ? bb.buf : bo.buf), .offset = 0, .range = bytes },
            { .buffer = (suite[k].arity >= 3 ? bc.buf : bo.buf), .offset = 0, .range = bytes },
            { .buffer = bo.buf, .offset = 0, .range = bytes },
        };
        VkWriteDescriptorSet writes[4];
        for (int b = 0; b < nbind; b++) {
            writes[b] = (VkWriteDescriptorSet){
                .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                .dstSet = ds,
                .dstBinding = (uint32_t)b,
                .descriptorCount = 1,
                .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
                .pBufferInfo = &dbis[b],
            };
        }
        vkUpdateDescriptorSets(dev, (uint32_t)nbind, writes, 0, NULL);

        for (int m = 0; m < 2; m++) {
            const char *mode = (m == 0) ? "fast" : "exact";
            char path[512];
            snprintf(path, sizeof(path), "%s/%s__%s.spv", fx_dir, suite[k].name, mode);
            size_t len = 0;
            uint8_t *spv = read_file(path, &len);
            VkShaderModuleCreateInfo smci = { .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = len, .pCode = (const uint32_t *)spv };
            VkShaderModule sm;
            if (vkCreateShaderModule(dev, &smci, NULL, &sm) != VK_SUCCESS) exit(2);
            free(spv);
            VkComputePipelineCreateInfo cpci2 = {
                .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
                .stage = { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = sm, .pName = "main" },
                .layout = pl,
            };
            VkPipeline pipe;
            if (vkCreateComputePipelines(dev, VK_NULL_HANDLE, 1, &cpci2, NULL, &pipe) != VK_SUCCESS) exit(2);

            memset(bo.ptr, 0, bytes);
            double t0 = now_ms();
            VkCommandBufferBeginInfo bi = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
            vkBeginCommandBuffer(cb, &bi);
            vkCmdBindPipeline(cb, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
            vkCmdBindDescriptorSets(cb, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &ds, 0, NULL);
            vkCmdDispatch(cb, count / 64u, 1, 1);
            vkEndCommandBuffer(cb);
            VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cb };
            if (vkQueueSubmit(queue, 1, &si, VK_NULL_HANDLE) != VK_SUCCESS) exit(2);
            if (vkQueueWaitIdle(queue) != VK_SUCCESS) exit(2);
            double dt = now_ms() - t0;

            uint32_t *got = bo.ptr;
            uint64_t digest = fnv1a64_canonical(got, count);
            if (!suite[k].is_trans) {
                uint32_t diffs = 0, max_ulp = 0;
                for (uint32_t i = 0; i < count; i++) {
                    uint32_t want = 0;
                    if (k == 0) want = sm01_add_f32(pa[i], pb[i]);
                    else if (k == 1) want = sm01_sub_f32(pa[i], pb[i]);
                    else if (k == 2) want = sm01_mul_f32(pa[i], pb[i]);
                    else if (k == 3) want = sm01_div_f32(pa[i], pb[i]);
                    else if (k == 4) want = sm01_sqrt_f32(pa[i]);
                    else if (k == 5) want = sm01_fma_f32(pa[i], pb[i], pc[i]);
                    else want = sm01_lt_f32(pa[i], pb[i]);
                    int same = (k == 6) ? (got[i] == want) : sm01_eq_exact(got[i], want);
                    if (!same) {
                        diffs++;
                        uint32_t u = (k == 6) ? 1u : sm01_ulp_diff(got[i], want);
                        if (u > max_ulp) max_ulp = u;
                    }
                }
                printf("  %-13s %-6s N=%u diffs=%u max_ulp=%u fnv1a64=0x%016llx ms=%.2f\n",
                       suite[k].name, mode, count, diffs, max_ulp, (unsigned long long)digest, dt);
                if (m == 1 && diffs > 0) failed = 1;
            } else {
                printf("  %-13s %-6s N=%u fnv1a64=0x%016llx ms=%.2f\n",
                       suite[k].name, mode, count, (unsigned long long)digest, dt);
            }
            vkDestroyPipeline(dev, pipe, NULL);
            vkDestroyShaderModule(dev, sm, NULL);
        }
        vkDestroyDescriptorPool(dev, dp, NULL);
        vkDestroyPipelineLayout(dev, pl, NULL);
        vkDestroyDescriptorSetLayout(dev, dsl, NULL);
    }

    free_buf(dev, &ba); free_buf(dev, &bb); free_buf(dev, &bc); free_buf(dev, &bo);
    vkDestroyCommandPool(dev, pool, NULL);
    vkDestroyDevice(dev, NULL);
    vkDestroyInstance(inst, NULL);
    return failed;
}
#endif
