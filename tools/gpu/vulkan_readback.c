/*
 * Linux Vulkan 1.2 compute + offscreen render readback harness for Slime-emitted SPIR-V 1.3.
 * Explicitly reports VkPhysicalDeviceProperties.deviceName and deviceType so software
 * (CPU / Lavapipe) vs integrated vs discrete GPU execution is always distinguished.
 *
 * Build on Linux (requires vulkan headers + loader):
 *   cc -std=c11 -O2 -Wall -Wextra -Werror tools/gpu/vulkan_readback.c -lvulkan -lm -o vulkan_readback
 * Run:
 *   ./vulkan_readback target/gpu-fixtures
 */

#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>

#define CHECK_VK(expr)                                                                 \
    do {                                                                               \
        VkResult _r = (expr);                                                          \
        if (_r != VK_SUCCESS) {                                                        \
            fprintf(stderr, "Vulkan error %d at %s:%d: %s\n", (int)_r, __FILE__,       \
                    __LINE__, #expr);                                                  \
            return 1;                                                                  \
        }                                                                              \
    } while (0)

static const char *device_type_name(VkPhysicalDeviceType t) {
    switch (t) {
        case VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU: return "DISCRETE_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU: return "INTEGRATED_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU: return "VIRTUAL_GPU";
        case VK_PHYSICAL_DEVICE_TYPE_CPU: return "CPU";
        default: return "OTHER";
    }
}

static uint32_t *read_spv(const char *dir, const char *name, size_t *bytes_out) {
    char path[1024];
    snprintf(path, sizeof(path), "%s/%s.spv", dir, name);
    FILE *fp = fopen(path, "rb");
    if (!fp) {
        fprintf(stderr, "Cannot open %s\n", path);
        return NULL;
    }
    fseek(fp, 0, SEEK_END);
    long sz = ftell(fp);
    fseek(fp, 0, SEEK_SET);
    if (sz <= 0 || (sz % 4) != 0) {
        fclose(fp);
        fprintf(stderr, "Invalid SPIR-V size for %s: %ld\n", path, sz);
        return NULL;
    }
    uint32_t *buf = malloc((size_t)sz);
    if (!buf || fread(buf, 1, (size_t)sz, fp) != (size_t)sz) {
        fclose(fp);
        free(buf);
        fprintf(stderr, "Failed reading %s\n", path);
        return NULL;
    }
    fclose(fp);
    *bytes_out = (size_t)sz;
    return buf;
}

static uint32_t find_memory_type(VkPhysicalDevice phys, uint32_t mask, VkMemoryPropertyFlags want) {
    VkPhysicalDeviceMemoryProperties props;
    vkGetPhysicalDeviceMemoryProperties(phys, &props);
    for (uint32_t i = 0; i < props.memoryTypeCount; i++) {
        if ((mask & (1u << i)) && (props.memoryTypes[i].propertyFlags & want) == want) {
            return i;
        }
    }
    return UINT32_MAX;
}

typedef struct {
    VkBuffer buf;
    VkDeviceMemory mem;
    VkDeviceSize size;
} HostBuf;

static int create_host_buf(VkPhysicalDevice phys, VkDevice dev, VkDeviceSize size,
                           VkBufferUsageFlags usage, HostBuf *out) {
    VkBufferCreateInfo bi = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = size,
        .usage = usage,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE,
    };
    CHECK_VK(vkCreateBuffer(dev, &bi, NULL, &out->buf));
    VkMemoryRequirements req;
    vkGetBufferMemoryRequirements(dev, out->buf, &req);
    uint32_t mt = find_memory_type(phys, req.memoryTypeBits,
                                   VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                       VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    if (mt == UINT32_MAX) {
        fprintf(stderr, "No host-visible coherent memory type\n");
        return 1;
    }
    VkMemoryAllocateInfo ai = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = req.size,
        .memoryTypeIndex = mt,
    };
    CHECK_VK(vkAllocateMemory(dev, &ai, NULL, &out->mem));
    CHECK_VK(vkBindBufferMemory(dev, out->buf, out->mem, 0));
    out->size = size;
    return 0;
}

static void destroy_host_buf(VkDevice dev, HostBuf *b) {
    if (b->buf) vkDestroyBuffer(dev, b->buf, NULL);
    if (b->mem) vkFreeMemory(dev, b->mem, NULL);
}

static int run_compute_2buf(VkDevice dev, VkQueue queue, VkCommandPool pool,
                            VkPhysicalDevice phys, const char *dir, const char *name,
                            const char *entry, const void *in_data, VkDeviceSize in_bytes,
                            VkDeviceSize out_bytes, uint32_t gx, void *out_copy) {
    size_t spv_bytes = 0;
    uint32_t *spv = read_spv(dir, name, &spv_bytes);
    if (!spv) return 1;
    VkShaderModuleCreateInfo smi = {
        .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = spv_bytes,
        .pCode = spv,
    };
    VkShaderModule mod = VK_NULL_HANDLE;
    VkResult res = vkCreateShaderModule(dev, &smi, NULL, &mod);
    free(spv);
    if (res != VK_SUCCESS) return 1;

    HostBuf in_buf = {0}, out_buf = {0};
    if (create_host_buf(phys, dev, in_bytes, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, &in_buf) ||
        create_host_buf(phys, dev, out_bytes, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, &out_buf)) {
        return 1;
    }
    void *mapped = NULL;
    CHECK_VK(vkMapMemory(dev, in_buf.mem, 0, in_bytes, 0, &mapped));
    memcpy(mapped, in_data, in_bytes);
    vkUnmapMemory(dev, in_buf.mem);

    VkDescriptorSetLayoutBinding bindings[2] = {
        { .binding = 0, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = 1, .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT },
        { .binding = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = 1, .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT },
    };
    VkDescriptorSetLayoutCreateInfo dslci = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        .bindingCount = 2,
        .pBindings = bindings,
    };
    VkDescriptorSetLayout dsl = VK_NULL_HANDLE;
    CHECK_VK(vkCreateDescriptorSetLayout(dev, &dslci, NULL, &dsl));

    VkPipelineLayoutCreateInfo plci = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .setLayoutCount = 1,
        .pSetLayouts = &dsl,
    };
    VkPipelineLayout pl = VK_NULL_HANDLE;
    CHECK_VK(vkCreatePipelineLayout(dev, &plci, NULL, &pl));

    VkComputePipelineCreateInfo cpci = {
        .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            .stage = VK_SHADER_STAGE_COMPUTE_BIT,
            .module = mod,
            .pName = entry,
        },
        .layout = pl,
    };
    VkPipeline pipe = VK_NULL_HANDLE;
    CHECK_VK(vkCreateComputePipelines(dev, VK_NULL_HANDLE, 1, &cpci, NULL, &pipe));

    VkDescriptorPoolSize pool_sz = { .type = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = 2 };
    VkDescriptorPoolCreateInfo dpci = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        .maxSets = 1,
        .poolSizeCount = 1,
        .pPoolSizes = &pool_sz,
    };
    VkDescriptorPool dpool = VK_NULL_HANDLE;
    CHECK_VK(vkCreateDescriptorPool(dev, &dpci, NULL, &dpool));

    VkDescriptorSetAllocateInfo dsai = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        .descriptorPool = dpool,
        .descriptorSetCount = 1,
        .pSetLayouts = &dsl,
    };
    VkDescriptorSet dset = VK_NULL_HANDLE;
    CHECK_VK(vkAllocateDescriptorSets(dev, &dsai, &dset));

    VkDescriptorBufferInfo bi0 = { .buffer = in_buf.buf, .range = in_bytes };
    VkDescriptorBufferInfo bi1 = { .buffer = out_buf.buf, .range = out_bytes };
    VkWriteDescriptorSet writes[2] = {
        { .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = dset, .dstBinding = 0, .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &bi0 },
        { .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = dset, .dstBinding = 1, .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &bi1 },
    };
    vkUpdateDescriptorSets(dev, 2, writes, 0, NULL);

    VkCommandBufferAllocateInfo cbai = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
        .commandBufferCount = 1,
    };
    VkCommandBuffer cmd = VK_NULL_HANDLE;
    CHECK_VK(vkAllocateCommandBuffers(dev, &cbai, &cmd));
    VkCommandBufferBeginInfo cbbi = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
    CHECK_VK(vkBeginCommandBuffer(cmd, &cbbi));
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipe);
    vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &dset, 0, NULL);
    vkCmdDispatch(cmd, gx, 1, 1);
    CHECK_VK(vkEndCommandBuffer(cmd));

    VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd };
    CHECK_VK(vkQueueSubmit(queue, 1, &si, VK_NULL_HANDLE));
    CHECK_VK(vkQueueWaitIdle(queue));

    CHECK_VK(vkMapMemory(dev, out_buf.mem, 0, out_bytes, 0, &mapped));
    memcpy(out_copy, mapped, out_bytes);
    vkUnmapMemory(dev, out_buf.mem);

    vkFreeCommandBuffers(dev, pool, 1, &cmd);
    vkDestroyDescriptorPool(dev, dpool, NULL);
    vkDestroyPipeline(dev, pipe, NULL);
    vkDestroyPipelineLayout(dev, pl, NULL);
    vkDestroyDescriptorSetLayout(dev, dsl, NULL);
    destroy_host_buf(dev, &in_buf);
    destroy_host_buf(dev, &out_buf);
    vkDestroyShaderModule(dev, mod, NULL);
    return 0;
}

static int run_offscreen_render(VkDevice dev, VkQueue queue, VkCommandPool pool,
                                VkPhysicalDevice phys, const char *dir, uint32_t *lit_out) {
    size_t spv_bytes = 0;
    uint32_t *spv = read_spv(dir, "particles_draw", &spv_bytes);
    if (!spv) return 1;
    VkShaderModuleCreateInfo smi = {
        .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = spv_bytes,
        .pCode = spv,
    };
    VkShaderModule mod = VK_NULL_HANDLE;
    VkResult res = vkCreateShaderModule(dev, &smi, NULL, &mod);
    free(spv);
    if (res != VK_SUCCESS) return 1;

    const uint32_t W = 256, H = 256, N = 1024;
    VkImageCreateInfo ici = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        .imageType = VK_IMAGE_TYPE_2D,
        .format = VK_FORMAT_R8G8B8A8_UNORM,
        .extent = { W, H, 1 },
        .mipLevels = 1,
        .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT,
        .tiling = VK_IMAGE_TILING_OPTIMAL,
        .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
        .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED,
    };
    VkImage img = VK_NULL_HANDLE;
    CHECK_VK(vkCreateImage(dev, &ici, NULL, &img));
    VkMemoryRequirements ireq;
    vkGetImageMemoryRequirements(dev, img, &ireq);
    uint32_t imt = find_memory_type(phys, ireq.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    if (imt == UINT32_MAX) {
        fprintf(stderr, "No device-local memory type for offscreen image\n");
        return 1;
    }
    VkMemoryAllocateInfo iai = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = ireq.size, .memoryTypeIndex = imt };
    VkDeviceMemory imem = VK_NULL_HANDLE;
    CHECK_VK(vkAllocateMemory(dev, &iai, NULL, &imem));
    CHECK_VK(vkBindImageMemory(dev, img, imem, 0));

    VkImageViewCreateInfo ivci = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        .image = img,
        .viewType = VK_IMAGE_VIEW_TYPE_2D,
        .format = VK_FORMAT_R8G8B8A8_UNORM,
        .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
    };
    VkImageView view = VK_NULL_HANDLE;
    CHECK_VK(vkCreateImageView(dev, &ivci, NULL, &view));

    VkAttachmentDescription att = {
        .format = VK_FORMAT_R8G8B8A8_UNORM,
        .samples = VK_SAMPLE_COUNT_1_BIT,
        .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR,
        .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
        .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED,
        .finalLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
    };
    VkAttachmentReference aref = { .attachment = 0, .layout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL };
    VkSubpassDescription sp = { .pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS, .colorAttachmentCount = 1, .pColorAttachments = &aref };
    VkRenderPassCreateInfo rpci = { .sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO, .attachmentCount = 1, .pAttachments = &att, .subpassCount = 1, .pSubpasses = &sp };
    VkRenderPass rp = VK_NULL_HANDLE;
    CHECK_VK(vkCreateRenderPass(dev, &rpci, NULL, &rp));

    VkFramebufferCreateInfo fbci = { .sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO, .renderPass = rp, .attachmentCount = 1, .pAttachments = &view, .width = W, .height = H, .layers = 1 };
    VkFramebuffer fb = VK_NULL_HANDLE;
    CHECK_VK(vkCreateFramebuffer(dev, &fbci, NULL, &fb));

    HostBuf ubo = {0}, pos_buf = {0}, col_buf = {0}, read_buf = {0};
    if (create_host_buf(phys, dev, 16, VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT, &ubo) ||
        create_host_buf(phys, dev, N * 8, VK_BUFFER_USAGE_VERTEX_BUFFER_BIT, &pos_buf) ||
        create_host_buf(phys, dev, N * 16, VK_BUFFER_USAGE_VERTEX_BUFFER_BIT, &col_buf) ||
        create_host_buf(phys, dev, (VkDeviceSize)W * H * 4, VK_BUFFER_USAGE_TRANSFER_DST_BIT, &read_buf)) {
        return 1;
    }
    void *mp = NULL;
    float u[4] = { 0.0f, 0.04f, 1.0f, 0.0f };
    CHECK_VK(vkMapMemory(dev, ubo.mem, 0, 16, 0, &mp)); memcpy(mp, u, 16); vkUnmapMemory(dev, ubo.mem);
    CHECK_VK(vkMapMemory(dev, pos_buf.mem, 0, N * 8, 0, &mp));
    float *pp = (float *)mp;
    for (uint32_t i = 0; i < N; i++) {
        float t = (float)i / (float)N;
        float a = t * 6.2831853f * 9.0f;
        pp[i * 2] = cosf(a) * (0.1f + 0.7f * t);
        pp[i * 2 + 1] = sinf(a) * (0.1f + 0.7f * t);
    }
    vkUnmapMemory(dev, pos_buf.mem);
    CHECK_VK(vkMapMemory(dev, col_buf.mem, 0, N * 16, 0, &mp));
    float *cp = (float *)mp;
    for (uint32_t i = 0; i < N; i++) {
        cp[i * 4] = 0.2f; cp[i * 4 + 1] = 0.9f; cp[i * 4 + 2] = 0.95f; cp[i * 4 + 3] = 1.0f;
    }
    vkUnmapMemory(dev, col_buf.mem);

    VkDescriptorSetLayoutBinding ub = { .binding = 0, .descriptorType = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, .descriptorCount = 1, .stageFlags = VK_SHADER_STAGE_VERTEX_BIT };
    VkDescriptorSetLayoutCreateInfo dslci = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = 1, .pBindings = &ub };
    VkDescriptorSetLayout dsl = VK_NULL_HANDLE;
    CHECK_VK(vkCreateDescriptorSetLayout(dev, &dslci, NULL, &dsl));
    VkPipelineLayoutCreateInfo plci = { .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 1, .pSetLayouts = &dsl };
    VkPipelineLayout pl = VK_NULL_HANDLE;
    CHECK_VK(vkCreatePipelineLayout(dev, &plci, NULL, &pl));

    VkPipelineShaderStageCreateInfo stages[2] = {
        { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_VERTEX_BIT, .module = mod, .pName = "particles_vs" },
        { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_FRAGMENT_BIT, .module = mod, .pName = "particles_fs" },
    };
    VkVertexInputBindingDescription vbd[2] = {
        { .binding = 0, .stride = 8, .inputRate = VK_VERTEX_INPUT_RATE_INSTANCE },
        { .binding = 1, .stride = 16, .inputRate = VK_VERTEX_INPUT_RATE_INSTANCE },
    };
    VkVertexInputAttributeDescription vad[2] = {
        { .location = 0, .binding = 0, .format = VK_FORMAT_R32G32_SFLOAT, .offset = 0 },
        { .location = 1, .binding = 1, .format = VK_FORMAT_R32G32B32A32_SFLOAT, .offset = 0 },
    };
    VkPipelineVertexInputStateCreateInfo vis = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
        .vertexBindingDescriptionCount = 2, .pVertexBindingDescriptions = vbd,
        .vertexAttributeDescriptionCount = 2, .pVertexAttributeDescriptions = vad,
    };
    VkPipelineInputAssemblyStateCreateInfo ias = { .sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP };
    VkViewport vp = { 0, 0, (float)W, (float)H, 0, 1 };
    VkRect2D sc = { {0, 0}, {W, H} };
    VkPipelineViewportStateCreateInfo vps = { .sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, .viewportCount = 1, .pViewports = &vp, .scissorCount = 1, .pScissors = &sc };
    VkPipelineRasterizationStateCreateInfo rs = { .sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .polygonMode = VK_POLYGON_MODE_FILL, .cullMode = VK_CULL_MODE_NONE, .lineWidth = 1.0f };
    VkPipelineMultisampleStateCreateInfo ms = { .sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO, .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT };
    VkPipelineColorBlendAttachmentState cba = { .colorWriteMask = 0xF };
    VkPipelineColorBlendStateCreateInfo cbs = { .sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO, .attachmentCount = 1, .pAttachments = &cba };
    VkGraphicsPipelineCreateInfo gpci = {
        .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        .stageCount = 2, .pStages = stages,
        .pVertexInputState = &vis, .pInputAssemblyState = &ias, .pViewportState = &vps,
        .pRasterizationState = &rs, .pMultisampleState = &ms, .pColorBlendState = &cbs,
        .layout = pl, .renderPass = rp,
    };
    VkPipeline pipe = VK_NULL_HANDLE;
    CHECK_VK(vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &gpci, NULL, &pipe));

    VkDescriptorPoolSize psz = { .type = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, .descriptorCount = 1 };
    VkDescriptorPoolCreateInfo dpci = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = 1, .poolSizeCount = 1, .pPoolSizes = &psz };
    VkDescriptorPool dpool = VK_NULL_HANDLE;
    CHECK_VK(vkCreateDescriptorPool(dev, &dpci, NULL, &dpool));
    VkDescriptorSetAllocateInfo dsai = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, .descriptorPool = dpool, .descriptorSetCount = 1, .pSetLayouts = &dsl };
    VkDescriptorSet dset = VK_NULL_HANDLE;
    CHECK_VK(vkAllocateDescriptorSets(dev, &dsai, &dset));
    VkDescriptorBufferInfo ubi = { .buffer = ubo.buf, .range = 16 };
    VkWriteDescriptorSet wds = { .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = dset, .dstBinding = 0, .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, .pBufferInfo = &ubi };
    vkUpdateDescriptorSets(dev, 1, &wds, 0, NULL);

    VkCommandBufferAllocateInfo cbai = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1 };
    VkCommandBuffer cmd = VK_NULL_HANDLE;
    CHECK_VK(vkAllocateCommandBuffers(dev, &cbai, &cmd));
    VkCommandBufferBeginInfo cbbi = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO };
    CHECK_VK(vkBeginCommandBuffer(cmd, &cbbi));
    VkClearValue clear = { .color = { .float32 = { 0.0f, 0.0f, 0.0f, 1.0f } } };
    VkRenderPassBeginInfo rpbi = { .sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, .renderPass = rp, .framebuffer = fb, .renderArea = { {0, 0}, {W, H} }, .clearValueCount = 1, .pClearValues = &clear };
    vkCmdBeginRenderPass(cmd, &rpbi, VK_SUBPASS_CONTENTS_INLINE);
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
    vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pl, 0, 1, &dset, 0, NULL);
    VkBuffer vbs[2] = { pos_buf.buf, col_buf.buf };
    VkDeviceSize offs[2] = { 0, 0 };
    vkCmdBindVertexBuffers(cmd, 0, 2, vbs, offs);
    vkCmdDraw(cmd, 4, N, 0, 0);
    vkCmdEndRenderPass(cmd);
    VkBufferImageCopy region = { .imageSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 }, .imageExtent = { W, H, 1 } };
    vkCmdCopyImageToBuffer(cmd, img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, read_buf.buf, 1, &region);
    CHECK_VK(vkEndCommandBuffer(cmd));

    VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd };
    CHECK_VK(vkQueueSubmit(queue, 1, &si, VK_NULL_HANDLE));
    CHECK_VK(vkQueueWaitIdle(queue));

    CHECK_VK(vkMapMemory(dev, read_buf.mem, 0, (VkDeviceSize)W * H * 4, 0, &mp));
    const uint8_t *px = (const uint8_t *)mp;
    uint32_t lit = 0;
    for (uint32_t i = 0; i < W * H; i++) {
        if (px[i * 4] > 10 || px[i * 4 + 1] > 10 || px[i * 4 + 2] > 10) lit++;
    }
    vkUnmapMemory(dev, read_buf.mem);
    *lit_out = lit;

    vkFreeCommandBuffers(dev, pool, 1, &cmd);
    vkDestroyDescriptorPool(dev, dpool, NULL);
    vkDestroyPipeline(dev, pipe, NULL);
    vkDestroyPipelineLayout(dev, pl, NULL);
    vkDestroyDescriptorSetLayout(dev, dsl, NULL);
    destroy_host_buf(dev, &ubo);
    destroy_host_buf(dev, &pos_buf);
    destroy_host_buf(dev, &col_buf);
    destroy_host_buf(dev, &read_buf);
    vkDestroyFramebuffer(dev, fb, NULL);
    vkDestroyRenderPass(dev, rp, NULL);
    vkDestroyImageView(dev, view, NULL);
    vkDestroyImage(dev, img, NULL);
    vkFreeMemory(dev, imem, NULL);
    vkDestroyShaderModule(dev, mod, NULL);
    return 0;
}

int main(int argc, char **argv) {
    const char *dir = argc > 1 ? argv[1] : "target/gpu-fixtures";
    VkApplicationInfo app = {
        .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "slime-vulkan-readback",
        .apiVersion = VK_API_VERSION_1_2,
    };
    VkInstanceCreateInfo ici = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app };
    VkInstance inst = VK_NULL_HANDLE;
    CHECK_VK(vkCreateInstance(&ici, NULL, &inst));

    uint32_t pcount = 0;
    CHECK_VK(vkEnumeratePhysicalDevices(inst, &pcount, NULL));
    if (pcount == 0) { fprintf(stderr, "No Vulkan physical devices found\n"); return 1; }
    VkPhysicalDevice *pdevs = calloc(pcount, sizeof(VkPhysicalDevice));
    CHECK_VK(vkEnumeratePhysicalDevices(inst, &pcount, pdevs));
    VkPhysicalDevice phys = pdevs[0];
    VkPhysicalDeviceProperties props;
    vkGetPhysicalDeviceProperties(phys, &props);
    free(pdevs);

    uint32_t qcount = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(phys, &qcount, NULL);
    VkQueueFamilyProperties *qprops = calloc(qcount, sizeof(VkQueueFamilyProperties));
    vkGetPhysicalDeviceQueueFamilyProperties(phys, &qcount, qprops);
    uint32_t qfam = UINT32_MAX;
    for (uint32_t i = 0; i < qcount; i++) {
        if ((qprops[i].queueFlags & (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT)) ==
            (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT)) {
            qfam = i;
            break;
        }
    }
    free(qprops);
    if (qfam == UINT32_MAX) { fprintf(stderr, "No graphics+compute queue family\n"); return 1; }

    float prio = 1.0f;
    VkDeviceQueueCreateInfo qci = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = qfam, .queueCount = 1, .pQueuePriorities = &prio };
    VkDeviceCreateInfo dci = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .queueCreateInfoCount = 1, .pQueueCreateInfos = &qci };
    VkDevice dev = VK_NULL_HANDLE;
    CHECK_VK(vkCreateDevice(phys, &dci, NULL, &dev));
    VkQueue queue = VK_NULL_HANDLE;
    vkGetDeviceQueue(dev, qfam, 0, &queue);
    VkCommandPoolCreateInfo cpci = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = qfam };
    VkCommandPool pool = VK_NULL_HANDLE;
    CHECK_VK(vkCreateCommandPool(dev, &cpci, NULL, &pool));

    const uint32_t COUNT = 4096, GROUPS = 64;
    float rin[4096], rout[64];
    for (uint32_t i = 0; i < COUNT; i++) rin[i] = (float)((int32_t)(i % 17) - 8) * 0.25f;
    if (run_compute_2buf(dev, queue, pool, phys, dir, "tiled_reduce", "tiled_reduce",
                         rin, sizeof(rin), sizeof(rout), GROUPS, rout)) return 1;
    double max_reduce_err = 0.0;
    for (uint32_t g = 0; g < GROUPS; g++) {
        double ref = 0.0;
        for (uint32_t i = 0; i < 64; i++) ref += (double)rin[g * 64 + i];
        double err = fabs((double)rout[g] - ref);
        if (err > max_reduce_err) max_reduce_err = err;
        if (err > 1e-3) { fprintf(stderr, "Vulkan tiled_reduce mismatch group %u\n", g); return 1; }
    }

    uint32_t pin[4096], pout[4096];
    for (uint32_t i = 0; i < COUNT; i++) pin[i] = (i % 13) + 1;
    if (run_compute_2buf(dev, queue, pool, phys, dir, "tiled_prefix_sum", "tiled_prefix_sum",
                         pin, sizeof(pin), sizeof(pout), GROUPS, pout)) return 1;
    for (uint32_t g = 0; g < GROUPS; g++) {
        uint32_t acc = 0;
        for (uint32_t i = 0; i < 64; i++) {
            acc += pin[g * 64 + i];
            if (pout[g * 64 + i] != acc) {
                fprintf(stderr, "Vulkan tiled_prefix_sum mismatch group %u idx %u\n", g, i);
                return 1;
            }
        }
    }

    uint32_t lit = 0;
    if (run_offscreen_render(dev, queue, pool, phys, dir, &lit)) return 1;
    if (lit < 100) { fprintf(stderr, "Vulkan particles_draw lit only %u pixels\n", lit); return 1; }

    printf("{\"deviceName\":\"%s\",\"deviceType\":\"%s\",\"apiVersion\":\"%u.%u.%u\",\"tiled_reduce_max_err\":%.3e,\"tiled_prefix_sum_exact\":true,\"particles_lit_pixels\":%u}\n",
           props.deviceName,
           device_type_name(props.deviceType),
           VK_VERSION_MAJOR(props.apiVersion),
           VK_VERSION_MINOR(props.apiVersion),
           VK_VERSION_PATCH(props.apiVersion),
           max_reduce_err,
           lit);

    vkDestroyCommandPool(dev, pool, NULL);
    vkDestroyDevice(dev, NULL);
    vkDestroyInstance(inst, NULL);
    return 0;
}
