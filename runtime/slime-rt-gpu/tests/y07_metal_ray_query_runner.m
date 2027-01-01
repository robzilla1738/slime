// Live Apple Metal hardware ray-query runner for Y07.
// Compiles exact MSL emitted by `slime_gpu::ray_query::emit_metal_ray_query_msl`,
// builds a real MTLAccelerationStructure, dispatches the compute kernel on the
// hardware GPU, and writes raw RayHitGpu structs back for CPU/BVH parity checks.

#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    float origin_tmin[4];
    float dir_tmax[4];
} RayDescGpu;

typedef struct {
    uint32_t hit;
    uint32_t prim_id;
    float t;
    float bary_u;
    float bary_v;
    uint32_t pad0;
    uint32_t pad1;
    uint32_t pad2;
} RayHitGpu;

static uint8_t *read_all(const char *path, size_t *out_len) {
    FILE *f = fopen(path, "rb");
    if (!f) {
        fprintf(stderr, "failed to open %s\n", path);
        return NULL;
    }
    if (fseek(f, 0, SEEK_END) != 0) {
        fclose(f);
        return NULL;
    }
    long sz = ftell(f);
    if (sz < 0 || fseek(f, 0, SEEK_SET) != 0) {
        fclose(f);
        return NULL;
    }
    uint8_t *buf = (uint8_t *)malloc((size_t)sz + 1u);
    if (!buf) {
        fclose(f);
        return NULL;
    }
    size_t got = (sz > 0) ? fread(buf, 1u, (size_t)sz, f) : 0u;
    fclose(f);
    if (got != (size_t)sz) {
        free(buf);
        return NULL;
    }
    buf[sz] = '\0';
    *out_len = (size_t)sz;
    return buf;
}

static int write_all(const char *path, const void *data, size_t len) {
    FILE *f = fopen(path, "wb");
    if (!f) {
        fprintf(stderr, "failed to write %s\n", path);
        return -1;
    }
    size_t put = (len > 0u) ? fwrite(data, 1u, len, f) : 0u;
    int close_rc = fclose(f);
    return (put == len && close_rc == 0) ? 0 : -1;
}

int main(int argc, char **argv) {
    if (argc != 6) {
        fprintf(stderr, "usage: %s <msl_path> <entry> <tris.bin> <rays.bin> <hits.bin>\n", argv[0]);
        return 2;
    }
    @autoreleasepool {
        const char *msl_path = argv[1];
        NSString *entry_name = [NSString stringWithUTF8String:argv[2]];
        const char *tris_path = argv[3];
        const char *rays_path = argv[4];
        const char *hits_path = argv[5];

        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        if (!device) {
            fprintf(stderr, "no Metal device available\n");
            return 3;
        }
        if (!device.supportsRaytracing) {
            fprintf(stderr, "Metal device %s does not support raytracing\n", device.name.UTF8String);
            return 4;
        }

        size_t msl_len = 0, tris_len = 0, rays_len = 0;
        uint8_t *msl_bytes = read_all(msl_path, &msl_len);
        uint8_t *tris_bytes = read_all(tris_path, &tris_len);
        uint8_t *rays_bytes = read_all(rays_path, &rays_len);
        if (!msl_bytes || !tris_bytes || !rays_bytes || tris_len < 4u || rays_len < 4u) {
            free(msl_bytes);
            free(tris_bytes);
            free(rays_bytes);
            return 5;
        }

        uint32_t tri_count = 0, ray_count = 0;
        memcpy(&tri_count, tris_bytes, 4u);
        memcpy(&ray_count, rays_bytes, 4u);
        size_t expected_tris = 4u + (size_t)tri_count * 9u * sizeof(float);
        size_t expected_rays = 4u + (size_t)ray_count * sizeof(RayDescGpu);
        if (tris_len != expected_tris || rays_len != expected_rays || tri_count == 0u || ray_count == 0u) {
            fprintf(stderr, "invalid input binary sizes\n");
            free(msl_bytes);
            free(tris_bytes);
            free(rays_bytes);
            return 6;
        }

        NSError *err = nil;
        NSString *msl_src = [[NSString alloc] initWithBytes:msl_bytes length:msl_len encoding:NSUTF8StringEncoding];
        MTLCompileOptions *opts = [[MTLCompileOptions alloc] init];
        opts.languageVersion = MTLLanguageVersion3_0;
        id<MTLLibrary> lib = [device newLibraryWithSource:msl_src options:opts error:&err];
        if (!lib) {
            fprintf(stderr, "MSL compile error: %s\n", err.localizedDescription.UTF8String);
            free(msl_bytes);
            free(tris_bytes);
            free(rays_bytes);
            return 7;
        }
        id<MTLFunction> fn = [lib newFunctionWithName:entry_name];
        if (!fn) {
            fprintf(stderr, "missing Metal entry point %s\n", entry_name.UTF8String);
            free(msl_bytes);
            free(tris_bytes);
            free(rays_bytes);
            return 8;
        }
        id<MTLComputePipelineState> pso = [device newComputePipelineStateWithFunction:fn error:&err];
        if (!pso) {
            fprintf(stderr, "pipeline error: %s\n", err.localizedDescription.UTF8String);
            free(msl_bytes);
            free(tris_bytes);
            free(rays_bytes);
            return 9;
        }

        size_t vert_bytes = (size_t)tri_count * 9u * sizeof(float);
        id<MTLBuffer> vbuf = [device newBufferWithBytes:tris_bytes + 4u
                                                 length:vert_bytes
                                                options:MTLResourceStorageModeShared];
        MTLAccelerationStructureTriangleGeometryDescriptor *geom =
            [MTLAccelerationStructureTriangleGeometryDescriptor descriptor];
        geom.vertexBuffer = vbuf;
        geom.vertexStride = 3u * sizeof(float);
        geom.vertexFormat = MTLAttributeFormatFloat3;
        geom.triangleCount = tri_count;
        geom.opaque = YES;

        MTLPrimitiveAccelerationStructureDescriptor *accel_desc =
            [MTLPrimitiveAccelerationStructureDescriptor descriptor];
        accel_desc.geometryDescriptors = @[ geom ];

        MTLAccelerationStructureSizes sizes = [device accelerationStructureSizesWithDescriptor:accel_desc];
        id<MTLAccelerationStructure> accel =
            [device newAccelerationStructureWithSize:sizes.accelerationStructureSize];
        id<MTLBuffer> scratch = [device newBufferWithLength:sizes.buildScratchBufferSize
                                                    options:MTLResourceStorageModePrivate];
        if (!accel || !scratch) {
            fprintf(stderr, "failed to allocate Metal acceleration structure\n");
            free(msl_bytes);
            free(tris_bytes);
            free(rays_bytes);
            return 10;
        }

        size_t hit_bytes = (size_t)ray_count * sizeof(RayHitGpu);
        id<MTLBuffer> ray_buf = [device newBufferWithBytes:rays_bytes + 4u
                                                    length:(size_t)ray_count * sizeof(RayDescGpu)
                                                   options:MTLResourceStorageModeShared];
        id<MTLBuffer> hit_buf = [device newBufferWithLength:hit_bytes
                                                    options:MTLResourceStorageModeShared];
        memset(hit_buf.contents, 0xA5, hit_bytes);
        id<MTLBuffer> count_buf = [device newBufferWithBytes:&ray_count
                                                      length:sizeof(uint32_t)
                                                     options:MTLResourceStorageModeShared];

        id<MTLCommandQueue> queue = [device newCommandQueue];
        id<MTLCommandBuffer> cmd = [queue commandBuffer];
        id<MTLAccelerationStructureCommandEncoder> as_enc = [cmd accelerationStructureCommandEncoder];
        [as_enc buildAccelerationStructure:accel
                                descriptor:accel_desc
                             scratchBuffer:scratch
                       scratchBufferOffset:0];
        [as_enc endEncoding];

        id<MTLComputeCommandEncoder> ce = [cmd computeCommandEncoder];
        [ce setComputePipelineState:pso];
        [ce setAccelerationStructure:accel atBufferIndex:0];
        [ce setBuffer:ray_buf offset:0 atIndex:1];
        [ce setBuffer:hit_buf offset:0 atIndex:2];
        [ce setBuffer:count_buf offset:0 atIndex:3];
        NSUInteger tg_w = 64u;
        if (tg_w > pso.maxTotalThreadsPerThreadgroup) {
            tg_w = pso.maxTotalThreadsPerThreadgroup;
        }
        [ce dispatchThreads:MTLSizeMake(ray_count, 1u, 1u)
            threadsPerThreadgroup:MTLSizeMake(tg_w, 1u, 1u)];
        [ce endEncoding];

        [cmd commit];
        [cmd waitUntilCompleted];
        if (cmd.status != MTLCommandBufferStatusCompleted) {
            fprintf(stderr, "GPU command failed: %s\n", cmd.error.localizedDescription.UTF8String);
            free(msl_bytes);
            free(tris_bytes);
            free(rays_bytes);
            return 11;
        }

        int wrc = write_all(hits_path, hit_buf.contents, hit_bytes);
        printf("METAL_RAY_QUERY_OK device=%s tris=%u rays=%u\n",
               device.name.UTF8String, tri_count, ray_count);
        free(msl_bytes);
        free(tris_bytes);
        free(rays_bytes);
        return (wrc == 0) ? 0 : 12;
    }
}
