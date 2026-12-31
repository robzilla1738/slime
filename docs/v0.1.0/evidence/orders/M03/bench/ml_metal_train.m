#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <CommonCrypto/CommonDigest.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static uint64_t next_u64(uint64_t *s) {
    *s += 0x9e3779b97f4a7c15ull;
    uint64_t z = *s;
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ull;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebull;
    return z ^ (z >> 31);
}

static float sym_f32(uint64_t *s, float lim) {
    double u = (double)(next_u64(s) >> 11) / 9007199254740992.0;
    return (float)((u * 2.0 - 1.0) * (double)lim);
}

static NSString *const kTrainMsl = @
"#include <metal_stdlib>\n"
"using namespace metal;\n"
"struct TrainArgs { int steps; float lr; };\n"
"kernel void train_cnn_det(\n"
"    device float *cw [[buffer(0)]],\n"
"    device float *cb [[buffer(1)]],\n"
"    device float *hw [[buffer(2)]],\n"
"    device float *hb [[buffer(3)]],\n"
"    device const float *xs [[buffer(4)]],\n"
"    device float *out_stats [[buffer(5)]],\n"
"    constant TrainArgs &args [[buffer(6)]],\n"
"    uint gid [[thread_position_in_grid]])\n"
"{\n"
"    if (gid != 0u) return;\n"
"    float mcw[36] = {0}, vcw[36] = {0}, mcb[4] = {0}, vcb[4] = {0};\n"
"    float mhw[16] = {0}, vhw[16] = {0}, mhb[4] = {0}, vhb[4] = {0};\n"
"    float loss0 = 0.0f, lossN = 0.0f;\n"
"    for (int st = 0; st < args.steps; st++) {\n"
"        float fm[4 * 4 * 16];\n"
"        float pooled[16];\n"
"        float logits[16];\n"
"        float dlogits[16];\n"
"        float total_loss = 0.0f;\n"
"        for (int bi = 0; bi < 4; bi++) {\n"
"            for (int co = 0; co < 4; co++) {\n"
"                float s = 0.0f;\n"
"                for (int oy = 0; oy < 4; oy++) {\n"
"                    for (int ox = 0; ox < 4; ox++) {\n"
"                        float accv = cb[co];\n"
"                        for (int ry = 0; ry < 3; ry++)\n"
"                            for (int rx = 0; rx < 3; rx++)\n"
"                                accv += xs[bi * 36 + (oy + ry) * 6 + (ox + rx)] * cw[co * 9 + ry * 3 + rx];\n"
"                        fm[(bi * 4 + co) * 16 + oy * 4 + ox] = accv;\n"
"                        if (accv > 0.0f) s += accv;\n"
"                    }\n"
"                }\n"
"                pooled[bi * 4 + co] = s / 16.0f;\n"
"            }\n"
"            float maxv = -1e30f;\n"
"            for (int o = 0; o < 4; o++) {\n"
"                float accv = hb[o];\n"
"                for (int k = 0; k < 4; k++) accv += pooled[bi * 4 + k] * hw[o * 4 + k];\n"
"                logits[bi * 4 + o] = accv;\n"
"                if (accv > maxv) maxv = accv;\n"
"            }\n"
"            float se = 0.0f;\n"
"            for (int o = 0; o < 4; o++) se += exp(logits[bi * 4 + o] - maxv);\n"
"            float lse = maxv + log(se);\n"
"            total_loss += lse - logits[bi * 4 + bi];\n"
"            for (int o = 0; o < 4; o++) {\n"
"                float p = exp(logits[bi * 4 + o] - lse);\n"
"                dlogits[bi * 4 + o] = ((o == bi) ? (p - 1.0f) : p) * 0.25f;\n"
"            }\n"
"        }\n"
"        float loss = total_loss * 0.25f;\n"
"        if (st == 0) loss0 = loss;\n"
"        lossN = loss;\n"
"        float dcw[36] = {0}, dcb[4] = {0}, dhw[16] = {0}, dhb[4] = {0}, dpooled[16] = {0};\n"
"        for (int bi = 0; bi < 4; bi++) {\n"
"            for (int o = 0; o < 4; o++) {\n"
"                float g = dlogits[bi * 4 + o];\n"
"                dhb[o] += g;\n"
"                for (int k = 0; k < 4; k++) {\n"
"                    dhw[o * 4 + k] += g * pooled[bi * 4 + k];\n"
"                    dpooled[bi * 4 + k] += g * hw[o * 4 + k];\n"
"                }\n"
"            }\n"
"            for (int co = 0; co < 4; co++) {\n"
"                float g = dpooled[bi * 4 + co] / 16.0f;\n"
"                for (int oy = 0; oy < 4; oy++) {\n"
"                    for (int ox = 0; ox < 4; ox++) {\n"
"                        if (fm[(bi * 4 + co) * 16 + oy * 4 + ox] > 0.0f) {\n"
"                            dcb[co] += g;\n"
"                            for (int ry = 0; ry < 3; ry++)\n"
"                                for (int rx = 0; rx < 3; rx++)\n"
"                                    dcw[co * 9 + ry * 3 + rx] += g * xs[bi * 36 + (oy + ry) * 6 + (ox + rx)];\n"
"                        }\n"
"                    }\n"
"                }\n"
"            }\n"
"        }\n"
"        float t = float(st + 1);\n"
"        float bc1 = 1.0f - pow(0.9f, t);\n"
"        float bc2 = 1.0f - pow(0.999f, t);\n"
"        for (int i = 0; i < 36; i++) {\n"
"            mcw[i] = 0.9f * mcw[i] + 0.1f * dcw[i];\n"
"            vcw[i] = 0.999f * vcw[i] + 0.001f * dcw[i] * dcw[i];\n"
"            cw[i] = cw[i] - args.lr * (mcw[i] / bc1) / (sqrt(vcw[i] / bc2) + 1.0e-8f);\n"
"        }\n"
"        for (int i = 0; i < 4; i++) {\n"
"            mcb[i] = 0.9f * mcb[i] + 0.1f * dcb[i];\n"
"            vcb[i] = 0.999f * vcb[i] + 0.001f * dcb[i] * dcb[i];\n"
"            cb[i] = cb[i] - args.lr * (mcb[i] / bc1) / (sqrt(vcb[i] / bc2) + 1.0e-8f);\n"
"        }\n"
"        for (int i = 0; i < 16; i++) {\n"
"            mhw[i] = 0.9f * mhw[i] + 0.1f * dhw[i];\n"
"            vhw[i] = 0.999f * vhw[i] + 0.001f * dhw[i] * dhw[i];\n"
"            hw[i] = hw[i] - args.lr * (mhw[i] / bc1) / (sqrt(vhw[i] / bc2) + 1.0e-8f);\n"
"        }\n"
"        for (int i = 0; i < 4; i++) {\n"
"            mhb[i] = 0.9f * mhb[i] + 0.1f * dhb[i];\n"
"            vhb[i] = 0.999f * vhb[i] + 0.001f * dhb[i] * dhb[i];\n"
"            hb[i] = hb[i] - args.lr * (mhb[i] / bc1) / (sqrt(vhb[i] / bc2) + 1.0e-8f);\n"
"        }\n"
"    }\n"
"    out_stats[0] = loss0;\n"
"    out_stats[1] = lossN;\n"
"}\n";

int main(void) {
    @autoreleasepool {
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) { fprintf(stderr, "no Metal device\n"); return 1; }
        MTLCompileOptions *opts = [[MTLCompileOptions alloc] init];
        opts.mathMode = MTLMathModeSafe;
        NSError *err = nil;
        id<MTLLibrary> lib = [dev newLibraryWithSource:kTrainMsl options:opts error:&err];
        if (!lib || err) { fprintf(stderr, "MSL err: %s\n", [[err localizedDescription] UTF8String]); return 2; }
        id<MTLComputePipelineState> pso = [dev newComputePipelineStateWithFunction:[lib newFunctionWithName:@"train_cnn_det"] error:&err];
        id<MTLCommandQueue> q = [dev newCommandQueue];

        uint64_t r1 = 1337, r2 = 1344;
        float cw[36], cb[4] = {0}, hw[16], hb[4] = {0}, xs[4 * 36];
        float clim = sqrtf(2.0f / 9.0f), hlim = sqrtf(6.0f / 8.0f);
        for (int i = 0; i < 36; i++) cw[i] = sym_f32(&r1, clim);
        for (int i = 0; i < 16; i++) hw[i] = sym_f32(&r2, hlim);
        for (int c = 0; c < 4; c++)
            for (int y = 0; y < 6; y++)
                for (int x = 0; x < 6; x++) {
                    float v = -0.5f;
                    if (c == 0 && (x == 2 || x == 3)) v = 1.0f;
                    else if (c == 1 && (y == 2 || y == 3)) v = 1.0f;
                    else if (c == 2 && (x == 2 || y == 2)) v = 1.0f;
                    else if (c == 3 && (x == 0 || x == 5 || y == 0 || y == 5)) v = 1.0f;
                    xs[c * 36 + y * 6 + x] = v;
                }

        id<MTLBuffer> bcw = [dev newBufferWithBytes:cw length:sizeof(cw) options:MTLResourceStorageModeShared];
        id<MTLBuffer> bcb = [dev newBufferWithBytes:cb length:sizeof(cb) options:MTLResourceStorageModeShared];
        id<MTLBuffer> bhw = [dev newBufferWithBytes:hw length:sizeof(hw) options:MTLResourceStorageModeShared];
        id<MTLBuffer> bhb = [dev newBufferWithBytes:hb length:sizeof(hb) options:MTLResourceStorageModeShared];
        id<MTLBuffer> bxs = [dev newBufferWithBytes:xs length:sizeof(xs) options:MTLResourceStorageModeShared];
        id<MTLBuffer> bst = [dev newBufferWithLength:8 options:MTLResourceStorageModeShared];
        struct { int steps; float lr; } args = { 60, 0.08f };
        id<MTLCommandBuffer> cb_cmd = [q commandBuffer];
        id<MTLComputeCommandEncoder> enc = [cb_cmd computeCommandEncoder];
        [enc setComputePipelineState:pso];
        [enc setBuffer:bcw offset:0 atIndex:0];
        [enc setBuffer:bcb offset:0 atIndex:1];
        [enc setBuffer:bhw offset:0 atIndex:2];
        [enc setBuffer:bhb offset:0 atIndex:3];
        [enc setBuffer:bxs offset:0 atIndex:4];
        [enc setBuffer:bst offset:0 atIndex:5];
        [enc setBytes:&args length:sizeof(args) atIndex:6];
        [enc dispatchThreads:MTLSizeMake(1, 1, 1) threadsPerThreadgroup:MTLSizeMake(1, 1, 1)];
        [enc endEncoding];
        [cb_cmd commit];
        [cb_cmd waitUntilCompleted];
        double gpu_ms = ([cb_cmd GPUEndTime] - [cb_cmd GPUStartTime]) * 1000.0;

        float flat[60];
        memcpy(flat, [bcw contents], 36 * 4);
        memcpy(flat + 36, [bcb contents], 4 * 4);
        memcpy(flat + 40, [bhw contents], 16 * 4);
        memcpy(flat + 56, [bhb contents], 4 * 4);
        unsigned char dig[CC_SHA256_DIGEST_LENGTH];
        CC_SHA256(flat, sizeof(flat), dig);
        char hex[65];
        for (int i = 0; i < 32; i++) sprintf(hex + i * 2, "%02x", dig[i]);
        float *st = (float *)[bst contents];
        printf("{\"runner\":\"metal4\",\"device\":\"%s\",\"loss0\":%.6f,\"lossN\":%.6f,\"gpu_ms\":%.5f,\"weights_sha256\":\"%s\"}\n",
               [[dev name] UTF8String], st[0], st[1], gpu_ms, hex);
    }
    return 0;
}
