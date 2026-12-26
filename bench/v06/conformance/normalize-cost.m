// Build the adjacent Slime fixture with --lib --emit-shaders on both compilers.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <math.h>
#include <stdint.h>
#include <string.h>

enum { rows = 1 << 20, width = 4, workgroup = 64, warmups = 8, trials = 40 };

typedef struct {
    unsigned numerical, zero_sign, nonfinite, beyond_one;
    uint32_t max_ulp;
} Differences;

static uint32_t bits(float value) {
    uint32_t word;
    memcpy(&word, &value, sizeof(word));
    return word;
}

static float sample(uint32_t *state) {
    uint32_t word = *state;
    word ^= word << 13;
    word ^= word >> 17;
    word ^= word << 5;
    *state = word;
    // Independent signs and exponents in a modest range around one.
    uint32_t encoding = (word & 0x81ffffffu) | 0x3e000000u;
    float value;
    memcpy(&value, &encoding, sizeof(value));
    return value;
}

static void reference(const float *input, float *output) {
    float sum = 0.0f;
    for (unsigned lane = 0; lane < width; lane++) {
        sum += input[lane] * input[lane];
    }
    float length = sqrtf(sum);
    for (unsigned lane = 0; lane < width; lane++) {
        output[lane] = input[lane] / length;
    }
}

static uint32_t ordered(float value) {
    uint32_t word = bits(value);
    return (word & 0x80000000u) ? ~word : word | 0x80000000u;
}

static void compare_lane(Differences *diff, float expected, float actual) {
    if (!isfinite(expected) || !isfinite(actual)) {
        diff->nonfinite++;
        return;
    }
    if (expected == actual) {
        if (bits(expected) != bits(actual)) diff->zero_sign++;
        return;
    }
    diff->numerical++;
    uint32_t a = ordered(expected), b = ordered(actual);
    uint32_t distance = a > b ? a - b : b - a;
    if (distance > 1) diff->beyond_one++;
    if (distance > diff->max_ulp) diff->max_ulp = distance;
}

static void compare_outputs(const char *corpus, const float *input,
                            const float *previous, const float *release, unsigned count) {
    Differences diffs[3] = {0};
    for (unsigned row = 0; row < count; row++) {
        float expected[width];
        reference(input + row * width, expected);
        for (unsigned lane = 0; lane < width; lane++) {
            unsigned offset = row * width + lane;
            compare_lane(&diffs[0], expected[lane], previous[offset]);
            compare_lane(&diffs[1], expected[lane], release[offset]);
            compare_lane(&diffs[2], previous[offset], release[offset]);
        }
    }
    const char *names[] = {"previous_vs_host", "release_vs_host", "release_vs_previous"};
    for (unsigned i = 0; i < 3; i++) {
        Differences d = diffs[i];
        printf("%s %s lanes=%u numerical=%u signed_zero=%u nonfinite=%u beyond_one_ulp=%u max_ulp=%u\n",
            corpus, names[i], count * width, d.numerical, d.zero_sign, d.nonfinite,
            d.beyond_one, d.max_ulp);
    }
    if (diffs[0].nonfinite || diffs[1].nonfinite ||
        diffs[0].max_ulp > 8 || diffs[1].max_ulp > 8) {
        fprintf(stderr, "GPU output failed the benchmark sanity check\n");
        exit(EXIT_FAILURE);
    }
}

static double dispatch(id<MTLCommandQueue> queue, id<MTLComputePipelineState> pipeline,
                       id<MTLBuffer> input, id<MTLBuffer> output, uint32_t count) {
    @autoreleasepool {
        id<MTLCommandBuffer> command = [queue commandBuffer];
        id<MTLComputeCommandEncoder> encoder = [command computeCommandEncoder];
        [encoder setComputePipelineState:pipeline];
        [encoder setBuffer:input offset:0 atIndex:0];
        [encoder setBuffer:output offset:0 atIndex:1];
        [encoder setBytes:&count length:sizeof(count) atIndex:2];
        [encoder dispatchThreadgroups:MTLSizeMake((count + workgroup - 1) / workgroup, 1, 1)
            threadsPerThreadgroup:MTLSizeMake(workgroup, 1, 1)];
        [encoder endEncoding];
        [command commit];
        [command waitUntilCompleted];
        double duration_us = (command.GPUEndTime - command.GPUStartTime) * 1e6;
        if (command.status != MTLCommandBufferStatusCompleted || !(duration_us > 0)) {
            NSLog(@"Metal dispatch failed or returned an invalid timestamp: %@", command.error);
            exit(EXIT_FAILURE);
        }
        return duration_us;
    }
}

static id<MTLComputePipelineState> load_pipeline(id<MTLDevice> device, const char *path) {
    NSError *error = nil;
    NSString *source = [NSString stringWithContentsOfFile:@(path)
        encoding:NSUTF8StringEncoding error:&error];
    id<MTLLibrary> library = source ? [device newLibraryWithSource:source options:nil error:&error] : nil;
    NSString *entry = @"unit_vec4_";
    id<MTLFunction> function = [library newFunctionWithName:entry];
    id<MTLComputePipelineState> pipeline =
        function ? [device newComputePipelineStateWithFunction:function error:&error] : nil;
    if (!pipeline) NSLog(@"Could not load %@ from %s: %@", entry, path, error);
    return pipeline;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc != 3) {
            fprintf(stderr, "usage: %s previous.msl release.msl\n", argv[0]);
            return EXIT_FAILURE;
        }
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        id<MTLCommandQueue> queue = [device newCommandQueue];
        if (!queue) {
            fprintf(stderr, "Metal device unavailable\n");
            return EXIT_FAILURE;
        }
        id<MTLComputePipelineState> pipelines[] = {
            load_pipeline(device, argv[1]), load_pipeline(device, argv[2]),
        };
        if (!pipelines[0] || !pipelines[1]) return EXIT_FAILURE;

        size_t bytes = rows * width * sizeof(float);
        id<MTLBuffer> input = [device newBufferWithLength:bytes options:MTLResourceStorageModeShared];
        id<MTLBuffer> output[] = {
            [device newBufferWithLength:bytes options:MTLResourceStorageModeShared],
            [device newBufferWithLength:bytes options:MTLResourceStorageModeShared],
        };
        if (!input || !output[0] || !output[1]) {
            fprintf(stderr, "Metal buffer allocation failed\n");
            return EXIT_FAILURE;
        }
        float *values = input.contents;
        uint32_t seed = 0x2606;
        for (unsigned lane = 0; lane < rows * width; lane++) values[lane] = sample(&seed);
        for (unsigned i = 0; i < 2; i++) memset(output[i].contents, 0xff, bytes);

        printf("device=%s rows=%d fields=%d workgroup=%d warmups=%d trials=%d seed=0x2606\n",
            device.name.UTF8String, rows, width, workgroup, warmups, trials);
        for (unsigned pair = 0; pair < warmups + trials; pair++) {
            double durations[2];
            for (unsigned j = 0; j < 2; j++) {
                unsigned i = j ^ (pair & 1);
                durations[i] = dispatch(queue, pipelines[i], input, output[i], rows);
            }
            if (pair >= warmups) {
                printf("trial=%u first=%s previous_us=%.3f release_us=%.3f\n",
                    pair - warmups + 1, (pair & 1) ? "release" : "previous",
                    durations[0], durations[1]);
            }
        }
        compare_outputs("ordinary", values, output[0].contents, output[1].contents, rows);

        // Check sign preservation on nonzero vectors separately from the timed corpus.
        const float zero_lanes[][width] = {
            {-0.0f, 0.0f, 3.0f, 4.0f},
            {0.0f, -0.0f, 3.0f, -4.0f},
            {-3.0f, 4.0f, -0.0f, 0.0f},
            {3.0f, 4.0f, 0.0f, -0.0f},
        };
        const uint32_t probe_rows = sizeof(zero_lanes) / sizeof(zero_lanes[0]);
        memcpy(values, zero_lanes, sizeof(zero_lanes));
        for (unsigned i = 0; i < 2; i++) {
            memset(output[i].contents, 0xff, sizeof(zero_lanes));
            dispatch(queue, pipelines[i], input, output[i], probe_rows);
        }
        compare_outputs("zero_lanes", values, output[0].contents, output[1].contents, probe_rows);
        return EXIT_SUCCESS;
    }
}
