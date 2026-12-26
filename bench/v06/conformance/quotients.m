// Isolated Metal dispatch timing. Build from the adjacent Slime fixture.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <math.h>

static float sample(uint32_t *state) {
    *state = *state * 1664525u + 1013904223u;
    // Normal, nonzero operands with independent signs and modest exponents.
    uint32_t bits = (*state & 0x87ffffffu) | 0x38000000u;
    float value;
    memcpy(&value, &bits, sizeof(value));
    return value;
}

static int compare(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc != 2) return 1;
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        id<MTLCommandQueue> queue = [device newCommandQueue];
        NSError *error = nil;
        NSString *src = [NSString stringWithContentsOfFile:@(argv[1])
            encoding:NSUTF8StringEncoding error:&error];
        if (!src || !queue) { NSLog(@"Missing input or GPU: %@", error); return 2; }
        id<MTLLibrary> lib = [device newLibraryWithSource:src options:nil error:&error];
        if (!lib) { NSLog(@"%@", error); return 3; }
        enum { rows = 1 << 20, lanes = 4 * rows, trials = 31, warmups = 5 };
        const uint32_t count = rows;
        id<MTLBuffer> buffers[4];
        for (int i = 0; i < 4; i++) {
            buffers[i] = [device newBufferWithLength:lanes * sizeof(float)
                options:MTLResourceStorageModeShared];
            if (!buffers[i]) return 4;
        }
        float *a = buffers[0].contents, *b = buffers[1].contents;
        uint32_t seed = 0x2606;
        for (int i = 0; i < lanes; i++) {
            a[i] = sample(&seed);
            b[i] = sample(&seed);
        }
        NSArray *names = @[@"ordinary", @"nearest"];
        id<MTLComputePipelineState> pipelines[2];
        for (int i = 0; i < 2; i++) {
            id<MTLFunction> fn = [lib newFunctionWithName:names[i]];
            if (!fn) return 5;
            pipelines[i] = [device newComputePipelineStateWithFunction:fn error:&error];
            if (!pipelines[i]) { NSLog(@"%@", error); return 6; }
        }
        double times[2][trials];
        printf("%s, %d float pairs, %d warmups and %d samples per path\n",
            device.name.UTF8String, lanes, warmups, trials);
        for (int step = -warmups; step < trials; step++) {
            for (int j = 0; j < 2; j++) {
                int i = j ^ (step & 1);
                id<MTLCommandBuffer> cmd = [queue commandBuffer];
                id<MTLComputeCommandEncoder> enc = [cmd computeCommandEncoder];
                [enc setComputePipelineState:pipelines[i]];
                [enc setBuffer:buffers[0] offset:0 atIndex:0];
                [enc setBuffer:buffers[1] offset:0 atIndex:1];
                [enc setBuffer:buffers[2+i] offset:0 atIndex:2];
                [enc setBytes:&count length:sizeof(count) atIndex:3];
                [enc dispatchThreadgroups:MTLSizeMake(rows/64,1,1)
                    threadsPerThreadgroup:MTLSizeMake(64,1,1)];
                [enc endEncoding];
                [cmd commit];
                [cmd waitUntilCompleted];
                if (cmd.status != MTLCommandBufferStatusCompleted) { NSLog(@"%@", cmd.error); return 7; }
                double us = (cmd.GPUEndTime - cmd.GPUStartTime) * 1e6;
                if (!(us > 0)) return 8;
                if (step >= 0) times[i][step] = us;
            }
        }
        for (int i = 0; i < 2; i++) {
            const float *out = buffers[2+i].contents;
            int differences = 0, beyond = 0;
            for (int k = 0; k < lanes; k++) {
                float expected = a[k] / b[k];
                if (expected == out[k]) continue;
                differences++;
                if (!isfinite(out[k]) || nextafterf(expected, out[k]) != out[k]) beyond++;
            }
            printf("%s GPU us", [names[i] UTF8String]);
            for (int k = 0; k < trials; k++) printf(" %.3f", times[i][k]);
            qsort(times[i], trials, sizeof(double), compare);
            printf("\nmedian %.3f us, p95 %.3f us, differences %d, beyond one neighbor %d\n",
                times[i][trials/2], times[i][(95 * trials - 1)/100], differences, beyond);
            if (i == 1 && differences) return 9;
        }
    }
    return 0;
}
