#define _POSIX_C_SOURCE 200809L
#include "suite.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static uint64_t now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        perror("clock_gettime");
        exit(1);
    }
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static void measure_digest(const char *name, SlimeSlice_U8 input, unsigned repeats) {
    uint8_t digest[32];
    SlimeMutSlice_U8 result = {digest, sizeof digest};
    for (int sample = -2; sample < 11; sample++) {
        uint64_t start = now_ns();
        for (unsigned i = 0; i < repeats; i++) {
            if (input.ptr) sha256(input, result);
            else sign(result);
        }
        uint64_t elapsed = now_ns() - start;
        if (sample < 0) continue;
        printf("%s %u %llu ", name, repeats, (unsigned long long)elapsed);
        for (size_t i = 0; i < sizeof digest; i++) printf("%02x", digest[i]);
        putchar('\n');
    }
}

static void measure_events(const char *name, size_t count, const char *payload, unsigned repeats) {
    size_t bytes = strlen(payload);
    size_t stride = bytes + 8; // "data: " and two line feeds
    size_t size = count * stride;
    uint8_t *input = malloc(size);
    uint8_t *output = malloc(size);
    uint32_t *ends = malloc(count * sizeof *ends);
    assert(input && output && ends);
    for (size_t i = 0; i < count; i++) {
        uint8_t *line = input + i * stride;
        memcpy(line, "data: ", 6);
        memcpy(line + 6, payload, bytes);
        memcpy(line + 6 + bytes, "\n\n", 2);
    }

    for (int sample = -2; sample < 11; sample++) {
        uint32_t parsed = 0;
        uint64_t start = now_ns();
        for (unsigned i = 0; i < repeats; i++) {
            parsed = events((SlimeSlice_U8){input, size}, (SlimeMutSlice_U8){output, size},
                            (SlimeMutSlice_U32){ends, count});
        }
        uint64_t elapsed = now_ns() - start;
        assert(parsed == count);
        for (size_t i = 0; i < count; i++) {
            assert(ends[i] == (i + 1) * bytes);
            assert(memcmp(output + i * bytes, payload, bytes) == 0);
        }
        if (sample >= 0) printf("%s %u %llu %u\n", name, repeats, (unsigned long long)elapsed, parsed);
    }
    free(ends);
    free(output);
    free(input);
}

int main(void) {
    static uint8_t pattern[1024 * 1024];
    for (size_t i = 0; i < sizeof pattern; i++) pattern[i] = (uint8_t)(i * 7 + 3);
    measure_digest("sha256_64", (SlimeSlice_U8){pattern, 64}, 20000);
    measure_digest("sha256_1MiB", (SlimeSlice_U8){pattern, sizeof pattern}, 3);
    measure_digest("sigv4", (SlimeSlice_U8){0}, 1000);
    measure_events("sse_short", 10000, "{\"a\":1}", 50);
    char payload[4097] = {0};
    memset(payload, 'x', 4096);
    measure_events("sse_long", 500, payload, 4);
}
