/*
 * E03 prototype event-path benchmark.
 *
 * Replays the exact sequence of (payload bytes, detail bytes) produced by
 * the live order-service prototype through the same e03_ring_event() writer
 * used on the request path. Trials rotate through three modes:
 *   control - reads the same trace without touching the ring,
 *   events  - writes only the 32-byte event headers (copy_bytes = 0),
 *   bytes   - writes headers and copies payload/detail bytes once.
 * The median difference per order request is the prototype's measured ring
 * cost for each mode. CPU time excludes host preemption.
 *
 * Usage: replay_bench <trace.bin> <requests-covered> [passes] [trials]
 * trace.bin is little-endian pairs of uint32 payload/detail byte counts.
 */
#include "ring.h"

#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

#define RING_BYTES (4u * 1024u * 1024u)
#define UNIT_EVENTS 4000000u

static uint64_t cpu_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static int cmp_double(const void *a, const void *b) {
    double x = *(const double *)a;
    double y = *(const double *)b;
    return (x > y) - (x < y);
}

static double median(double *values, int n) {
    qsort(values, (size_t)n, sizeof(double), cmp_double);
    return (n & 1) ? values[n / 2] : 0.5 * (values[n / 2 - 1] + values[n / 2]);
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <trace.bin> <requests-covered> [passes] [trials]\n", argv[0]);
        return 2;
    }
    const char *trace_path = argv[1];
    uint64_t requests_covered = strtoull(argv[2], NULL, 10);
    uint64_t passes = argc > 3 ? strtoull(argv[3], NULL, 10) : 20000u;
    int trials = argc > 4 ? atoi(argv[4]) : 15;
    int copy_flag = (argc > 100) ? 1 : 0;
    if (requests_covered == 0 || passes == 0 || trials < 10) {
        fprintf(stderr, "requests/passes must be positive and trials >= 10\n");
        return 2;
    }
    FILE *f = fopen(trace_path, "rb");
    if (!f) { perror("open trace"); return 2; }
    fseek(f, 0, SEEK_END);
    long bytes = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (bytes <= 0 || (bytes % 8) != 0) {
        fprintf(stderr, "trace must contain (payload, detail) uint32 pairs\n");
        return 2;
    }
    size_t pairs = (size_t)bytes / 8u;
    uint32_t *trace = (uint32_t *)malloc((size_t)bytes);
    if (!trace) return 2;
    if (fread(trace, sizeof(uint32_t), pairs * 2u, f) != pairs * 2u) {
        fprintf(stderr, "short trace read\n");
        return 2;
    }
    fclose(f);
    uint64_t total_payload = 0;
    uint32_t max_payload = 0, max_detail = 0;
    for (size_t i = 0; i < pairs; i++) {
        uint32_t plen = trace[i * 2u], dlen = trace[i * 2u + 1u];
        total_payload += (uint64_t)plen + dlen;
        if (plen > max_payload) max_payload = plen;
        if (dlen > max_detail) max_detail = dlen;
    }
    uint8_t *ring_buf = NULL;
    if (posix_memalign((void **)&ring_buf, 64, RING_BYTES) != 0 || !ring_buf) return 2;
    memset(ring_buf, 0, RING_BYTES);
    size_t pcap = (size_t)max_payload + 64u;
    size_t dcap = (size_t)max_detail + 64u;
    uint8_t *payload = (uint8_t *)malloc(pcap);
    uint8_t *detail = (uint8_t *)malloc(dcap);
    if (!payload || !detail) return 2;
    for (size_t i = 0; i < pcap; i++) payload[i] = (uint8_t)(i * 17u + 3u);
    for (size_t i = 0; i < dcap; i++) detail[i] = (uint8_t)(i * 31u + 5u);

    double *control = (double *)calloc((size_t)trials, sizeof(double));
    double *events = (double *)calloc((size_t)trials, sizeof(double));
    double *bytes_mode = (double *)calloc((size_t)trials, sizeof(double));
    double *unit = (double *)calloc((size_t)trials, sizeof(double));
    double *unit_control = (double *)calloc((size_t)trials, sizeof(double));
    if (!control || !events || !bytes_mode || !unit || !unit_control) return 2;
    int control_n = 0, events_n = 0, bytes_n = 0, unit_n = 0, unit_control_n = 0;
    volatile uint64_t sink = 0;
    for (int t = 0; t < trials; t++) {
        int mode = t % 5;
        e03_ring_t ring = {.buf = ring_buf, .cap = RING_BYTES};
        uint64_t t0 = cpu_ns();
        if (mode == 0) {
            for (uint64_t p = 0; p < passes; p++) {
                uint64_t acc = 0;
                for (size_t i = 0; i < pairs; i++) {
                    acc += (uint64_t)trace[i * 2u] + trace[i * 2u + 1u] + i;
                }
                sink = acc;
            }
        } else if (mode == 1 || mode == 2) {
            int copy = (mode == 2);
            for (uint64_t p = 0; p < passes; p++) {
                for (size_t i = 0; i < pairs; i++) {
                    uint32_t plen = trace[i * 2u], dlen = trace[i * 2u + 1u];
                    e03_ring_event(&ring, (uint8_t)((i & 0x3fu) + 1u), (uint64_t)i,
                                   (uint64_t)p ^ (uint64_t)i, payload, plen,
                                   detail, dlen, copy);
                }
            }
            sink = ring.cursor ^ ring.published ^ ring.events;
        } else if (mode == 3) {
            for (uint64_t i = 0; i < UNIT_EVENTS; i++) {
                e03_ring_event(&ring, 7u, i, i ^ 0xa5a5a5a5ULL, NULL, 0u, NULL, 0u, copy_flag);
            }
            sink = ring.cursor ^ ring.published ^ ring.events;
        } else {
            uint64_t acc = 0;
            for (uint64_t i = 0; i < UNIT_EVENTS; i++) {
                acc += (i ^ 0xa5a5a5a5ULL) + (i & 0x3fu);
            }
            sink = acc;
        }
        uint64_t dt = cpu_ns() - t0;
        if (mode == 0) control[control_n++] = (double)dt / (double)passes;
        else if (mode == 1) events[events_n++] = (double)dt / (double)passes;
        else if (mode == 2) bytes_mode[bytes_n++] = (double)dt / (double)passes;
        else if (mode == 3) unit[unit_n++] = (double)dt / (double)UNIT_EVENTS;
        else unit_control[unit_control_n++] = (double)dt / (double)UNIT_EVENTS;
    }
    (void)sink;
    if (control_n < 2 || events_n < 2 || bytes_n < 2 || unit_n < 2 || unit_control_n < 2) return 2;
    double c_med = median(control, control_n);
    double e_med = median(events, events_n);
    double b_med = median(bytes_mode, bytes_n);
    double u_med = median(unit, unit_n);
    double uc_med = median(unit_control, unit_control_n);
    double events_req = (e_med - c_med) / (double)requests_covered;
    double bytes_req = (b_med - c_med) / (double)requests_covered;
    double unit_net = u_med - uc_med;
    printf("{\"trace_events\":%zu,\"trace_payload_bytes\":%" PRIu64 ",\"requests_covered\":%" PRIu64
           ",\"passes\":%" PRIu64 ",\"trials\":%d,\"control_trials\":%d,\"events_trials\":%d,"
           "\"bytes_trials\":%d,\"unit_trials\":%d,\"unit_control_trials\":%d,"
           "\"control_ns_per_pass\":[",
           pairs, total_payload, requests_covered, passes, trials, control_n, events_n, bytes_n,
           unit_n, unit_control_n);
    for (int t = 0; t < control_n; t++) printf("%s%.3f", t ? "," : "", control[t]);
    printf("],\"events_ns_per_pass\":[");
    for (int t = 0; t < events_n; t++) printf("%s%.3f", t ? "," : "", events[t]);
    printf("],\"bytes_ns_per_pass\":[");
    for (int t = 0; t < bytes_n; t++) printf("%s%.3f", t ? "," : "", bytes_mode[t]);
    printf("],\"unit_event_ns_per_event\":[");
    for (int t = 0; t < unit_n; t++) printf("%s%.6f", t ? "," : "", unit[t]);
    printf("],\"unit_control_ns_per_event\":[");
    for (int t = 0; t < unit_control_n; t++) printf("%s%.6f", t ? "," : "", unit_control[t]);
    printf("],\"control_median_ns_per_pass\":%.3f,\"events_median_ns_per_pass\":%.3f,"
           "\"bytes_median_ns_per_pass\":%.3f,\"unit_event_median_ns_per_event\":%.6f,"
           "\"unit_control_median_ns_per_event\":%.6f,\"unit_event_net_ns_per_event\":%.6f,"
           "\"events_added_ns_per_request\":%.6f,\"bytes_added_ns_per_request\":%.6f,"
           "\"events_per_request\":%.6f,\"payload_bytes_per_request\":%.6f}\n",
           c_med, e_med, b_med, u_med, uc_med, unit_net, events_req, bytes_req,
           (double)pairs / (double)requests_covered,
           (double)total_payload / (double)requests_covered);
    free(control);
    free(events);
    free(bytes_mode);
    free(unit);
    free(unit_control);
    free(payload);
    free(detail);
    free(ring_buf);
    free(trace);
    return 0;
}
