/*
 * E03 microbenchmark: cost of writing one event into a lock-free per-core
 * ring buffer, plus the cost of copying a large payload into the same ring.
 *
 * The event writer is the exact e03_ring_event() used by the live order
 * service prototype (prototype/ring.h): one private 4 MiB ring per core,
 * four 64-bit header stores, a Release cursor publish every 64 events, and
 * an optional payload copy. CPU time is measured with CLOCK_PROCESS_CPUTIME_ID
 * so host preemption does not inflate the result.
 */
#include "ring.h"

#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define RING_BYTES (4u * 1024u * 1024u)
#define RUN_EVENTS 8000000u
#define TRIALS 11
#define PAYLOAD_BYTES 1024u
#define PAYLOAD_RUNS 1000000u

static uint64_t cpu_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static int cmp_u64(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a;
    uint64_t y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

static void write_event16(e03_ring_t *r, uint64_t header, uint64_t value) {
    size_t mask = (RING_BYTES / 8u) - 1u;
    size_t base = r->cursor;
    uint64_t *w = (uint64_t *)r->buf;
    w[base & mask] = header;
    w[(base + 1u) & mask] = value;
    r->cursor = base + 2u;
    r->events++;
    if ((r->events & 63u) == 0u) {
        __atomic_store_n(&r->published, r->cursor, __ATOMIC_RELEASE);
    }
}

static void write_event32_release(e03_ring_t *r, uint64_t kind_target,
                                  uint64_t seq, uint64_t digest, uint64_t value) {
    size_t mask = (RING_BYTES / 8u) - 1u;
    size_t base = r->cursor;
    uint64_t *w = (uint64_t *)r->buf;
    w[base & mask] = kind_target;
    w[(base + 1u) & mask] = seq;
    w[(base + 2u) & mask] = digest;
    w[(base + 3u) & mask] = value;
    r->cursor = base + 4u;
    r->events++;
    __atomic_store_n(&r->published, r->cursor, __ATOMIC_RELEASE);
}

static int bench_mode(int mode, size_t payload_len, int copy_flag, uint64_t *out_ns_per_trial) {
    uint8_t *ring_buf = NULL;
    if (posix_memalign((void **)&ring_buf, 64, RING_BYTES) != 0 || !ring_buf) return 0;
    uint8_t *payload = (uint8_t *)malloc(payload_len + 64u);
    if (!payload) { free(ring_buf); return 0; }
    for (size_t i = 0; i < payload_len + 64u; i++) payload[i] = (uint8_t)(i * 31u + 7u);

    for (int t = 0; t < TRIALS; t++) {
        memset(ring_buf, 0, RING_BYTES);
        e03_ring_t r = {.buf = ring_buf, .cap = RING_BYTES};
        uint64_t t0 = cpu_ns();
        volatile uint64_t sink = 0;
        switch (mode) {
            case 0: /* 32-byte event header, batched publish every 64 events */
                for (uint64_t i = 0; i < RUN_EVENTS; i++) {
                    e03_ring_event(&r, 7u, i, i ^ 0xa5a5a5a5ULL, NULL, 0u, NULL, 0u, copy_flag);
                }
                sink = r.cursor ^ r.published ^ r.events;
                break;
            case 1: /* 16-byte compact event, batched publish every 64 events */
                for (uint64_t i = 0; i < RUN_EVENTS; i++) {
                    write_event16(&r, (i << 16) | 0x8000ULL | 4u, i ^ 0x5a5a5a5aULL);
                }
                sink = r.cursor ^ r.published ^ r.events;
                break;
            case 2: /* 32-byte event, Release publish per event */
                for (uint64_t i = 0; i < RUN_EVENTS; i++) {
                    write_event32_release(&r, (i << 16) | 7u, i,
                                          i * 0x9e3779b97f4a7c15ULL, i ^ 0xa5a5a5a5ULL);
                }
                sink = r.cursor ^ r.published ^ r.events;
                break;
            case 3: /* 32-byte event + runtime-length payload copy */
                for (uint64_t i = 0; i < PAYLOAD_RUNS; i++) {
                    e03_ring_event(&r, 7u, i, i, payload, payload_len, NULL, 0u, 1);
                }
                sink = r.cursor ^ r.published ^ r.events ^ payload[0];
                break;
            case 4: /* payload memcpy alone into the ring */
                for (uint64_t i = 0; i < PAYLOAD_RUNS; i++) {
                    size_t off = (size_t)(i * payload_len) & (RING_BYTES - 1u);
                    size_t first = RING_BYTES - off;
                    if (first >= payload_len) {
                        memcpy(ring_buf + off, payload, payload_len);
                    } else {
                        memcpy(ring_buf + off, payload, first);
                        memcpy(ring_buf, payload + first, payload_len - first);
                    }
                }
                sink = ring_buf[0] ^ ring_buf[1];
                break;
            case 5: /* 32-byte event with empty payload/detail copy path */
                for (uint64_t i = 0; i < RUN_EVENTS; i++) {
                    e03_ring_event(&r, 7u, i, i, NULL, 0u, NULL, 0u, 1);
                }
                sink = r.cursor ^ r.published ^ r.events;
                break;
            case 6: { /* loop-overhead control for the event loops */
                uint64_t acc = 0;
                for (uint64_t i = 0; i < RUN_EVENTS; i++) {
                    acc += (i ^ 0xa5a5a5a5ULL) + (i & 0x3fu);
                }
                sink = acc;
                break;
            }
            case 7: { /* loop-overhead control for the payload loops */
                uint64_t acc = 0;
                for (uint64_t i = 0; i < PAYLOAD_RUNS; i++) {
                    acc += (i ^ 0xa5a5a5a5ULL) + payload_len;
                }
                sink = acc;
                break;
            }
            default:
                free(payload); free(ring_buf); return 0;
        }
        uint64_t dt = cpu_ns() - t0;
        (void)sink;
        out_ns_per_trial[t] = dt;
    }
    free(payload);
    free(ring_buf);
    return 1;
}

static void print_trial_stats(const char *name, int mode, size_t payload_len, int copy_flag,
                              uint64_t ops) {
    uint64_t raw[TRIALS];
    if (!bench_mode(mode, payload_len, copy_flag, raw)) {
        fprintf(stderr, "benchmark %s failed\n", name);
        exit(2);
    }
    uint64_t sorted[TRIALS];
    memcpy(sorted, raw, sizeof(raw));
    qsort(sorted, TRIALS, sizeof(uint64_t), cmp_u64);
    double median = (double)sorted[TRIALS / 2] / (double)ops;
    double p10 = (double)sorted[1] / (double)ops;
    double p90 = (double)sorted[TRIALS - 2] / (double)ops;
    double total = 0.0;
    for (int i = 0; i < TRIALS; i++) total += (double)raw[i] / (double)ops;
    printf("\"%s\":{\"ops\":%" PRIu64 ",\"trials\":%d,\"raw_ns\":[", name, ops, TRIALS);
    for (int i = 0; i < TRIALS; i++) {
        if (i) printf(",");
        printf("%" PRIu64, raw[i]);
    }
    printf("],\"median_ns_per_op\":%.6f,\"mean_ns_per_op\":%.6f,"
           "\"p10_ns_per_op\":%.6f,\"p90_ns_per_op\":%.6f}",
           median, total / TRIALS, p10, p90);
}

int main(int argc, char **argv) {
    size_t payload_len = argc > 1 ? (size_t)strtoull(argv[1], NULL, 10) : PAYLOAD_BYTES;
    if (payload_len == 0 || payload_len > 65536u) payload_len = PAYLOAD_BYTES;
    int copy_flag = (argc > 100) ? 1 : 0;
    printf("{\"ring_bytes\":%u,\"event_words\":4,\"publish_every\":64,"
           "\"payload_bytes\":%zu,\"results\":{",
           (unsigned)RING_BYTES, payload_len);
    print_trial_stats("event32_batched", 0, payload_len, copy_flag, RUN_EVENTS);
    printf(",");
    print_trial_stats("event16_batched", 1, payload_len, copy_flag, RUN_EVENTS);
    printf(",");
    print_trial_stats("event32_release_each", 2, payload_len, copy_flag, RUN_EVENTS);
    printf(",");
    print_trial_stats("event32_plus_payload", 3, payload_len, copy_flag, PAYLOAD_RUNS);
    printf(",");
    print_trial_stats("copy_payload_only", 4, payload_len, copy_flag, PAYLOAD_RUNS);
    printf(",");
    print_trial_stats("event32_copy_empty", 5, payload_len, copy_flag, RUN_EVENTS);
    printf(",");
    print_trial_stats("control_loop_events", 6, payload_len, copy_flag, RUN_EVENTS);
    printf(",");
    print_trial_stats("control_loop_payload", 7, payload_len, copy_flag, PAYLOAD_RUNS);
    printf("}}\n");
    return 0;
}
