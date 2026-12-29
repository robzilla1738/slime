/*
 * E03 prototype recorder: per-core lock-free event buffers for the native
 * order service. This is an experiment prototype, not the production
 * recorder. It implements the runtime record hooks used by the emitted
 * native order service and writes compact events into one private ring per
 * worker thread.
 *
 * Modes (SLIME_PROTO_MODE):
 *   bytes  - write a 32-byte event header and copy payload/detail bytes once
 *            into the per-core ring (default; complete compact capture).
 *   events - write only the 32-byte event header (counts events, not payload).
 *   noop   - receive hooks and count events without writing the ring.
 *
 * The ring is a preallocated anonymous mmap per thread, touched before use.
 * Event writes are plain stores; the published byte cursor uses a Release
 * store every 64 events (and on flush/exit). No locks or syscalls occur on
 * the request path.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#endif

#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>

#include "slime_store.h"
#include "ring.h"

#define PROTO_RING_BYTES (4u * 1024u * 1024u)
#define PROTO_MAX_KINDS 64u
#define PROTO_MAX_TRACE 65536u

_Atomic uint8_t slime_record_enabled = 1;
_Atomic uint8_t slime_record_events_active = 1;
_Atomic uint8_t slime_record_heap_active = 0;

enum { MODE_NOOP = 0, MODE_EVENTS = 1, MODE_BYTES = 2 };

typedef struct proto_tls {
    struct proto_tls *next;
    e03_ring_t ring;
    uint64_t seq;
    uint64_t events;
    uint64_t ring_bytes;
    uint64_t payload_bytes;
    uint64_t dropped;
    uint64_t wraps;
    uint64_t kinds[PROTO_MAX_KINDS];
    uint32_t site_line;
    uint32_t site_col;
    uint32_t *trace;
    size_t trace_len;
} proto_tls_t;

/* Two uint32 entries per event: payload bytes, detail bytes. */

static pthread_mutex_t s_tls_mu = PTHREAD_MUTEX_INITIALIZER;
static proto_tls_t *s_tls_head = NULL;
static _Thread_local proto_tls_t *s_tls = NULL;
static int s_mode = MODE_BYTES;
static int s_failed = 0;
static int s_summary_written = 0;
static int s_initialized = 0;
static int s_trace_enabled = 0;

static const char *mode_name(int mode) {
    if (mode == MODE_NOOP) return "noop";
    if (mode == MODE_EVENTS) return "events";
    return "bytes";
}

static void proto_write_summary(void);

static void proto_atexit(void) {
    proto_write_summary();
}

static void *proto_ring_alloc(size_t cap) {
    void *p = mmap(NULL, cap, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED) return NULL;
    /* Prefault the ring inside init/first-use so timed requests do not take
     * page faults for the prototype's memory. */
    memset(p, 0, cap);
    return p;
}

static proto_tls_t *proto_tls_new(void) {
    proto_tls_t *t = (proto_tls_t *)calloc(1u, sizeof(*t));
    if (!t) return NULL;
    t->ring.buf = (uint8_t *)proto_ring_alloc(PROTO_RING_BYTES);
    if (!t->ring.buf) {
        free(t);
        return NULL;
    }
    t->ring.cap = PROTO_RING_BYTES;
    if (s_trace_enabled) {
        t->trace = (uint32_t *)calloc(2u * PROTO_MAX_TRACE, sizeof(uint32_t));
    }
    pthread_mutex_lock(&s_tls_mu);
    t->next = s_tls_head;
    s_tls_head = t;
    pthread_mutex_unlock(&s_tls_mu);
    return t;
}

static inline proto_tls_t *proto_tls_get(void) {
    proto_tls_t *t = s_tls;
    if (__builtin_expect(t != NULL, 1)) return t;
    t = proto_tls_new();
    s_tls = t;
    return t;
}

/*
 * Record one event. `kind` fits in one byte. `payload`/`detail` are copied
 * only in bytes mode. Both lengths are always counted so the event-volume
 * summary is identical across modes.
 */
static inline void proto_event(uint8_t kind, uint64_t handle, uint64_t value,
                               const void *payload, size_t payload_len,
                               const void *detail, size_t detail_len) {
    proto_tls_t *t = proto_tls_get();
    if (!t) return;
    size_t bytes = payload_len + detail_len;
    t->seq++;
    t->events++;
    t->payload_bytes += (uint64_t)bytes;
    t->kinds[kind & (PROTO_MAX_KINDS - 1u)]++;
    if (t->trace && t->trace_len + 2u <= 2u * PROTO_MAX_TRACE) {
        t->trace[t->trace_len++] = (uint32_t)payload_len;
        t->trace[t->trace_len++] = (uint32_t)detail_len;
    }
    if (s_mode == MODE_NOOP) return;
    uint64_t value2 = value ^ ((uint64_t)detail_len << 32) ^
                      ((uint64_t)t->site_line << 8) ^ t->site_col;
    size_t before = t->ring.cursor;
    uint64_t ev_before = t->ring.events;
    e03_ring_event(&t->ring, kind, handle, value2, payload, payload_len,
                   detail, detail_len, s_mode == MODE_BYTES ? 1 : 0);
    if (t->ring.events == ev_before && (E03_EVENT_HEADER_BYTES + (s_mode == MODE_BYTES ? e03_round8(bytes) : 0u)) > t->ring.cap) {
        t->dropped++;
        return;
    }
    if (t->ring.cursor < before) t->wraps++;
    uint64_t written = E03_EVENT_HEADER_BYTES +
                       (s_mode == MODE_BYTES ? e03_round8(bytes) : 0u);
    t->ring_bytes += written;
}

static void proto_on_store(void *ctx, const slime_store_record_event_t *ev) {
    (void)ctx;
    if (!ev) return;
    uint64_t handle = ev->tx ? ev->tx : (ev->stmt ? ev->stmt : ev->conn);
    uint64_t value = ev->changes ^ ((uint64_t)(ev->outcome & 0x0fu) << 32) ^
                     ((uint64_t)ev->schema_version << 40) ^ (uint64_t)(uint32_t)ev->db_err;
    size_t dlen = ev->detail ? strlen(ev->detail) : 0u;
    proto_event((uint8_t)(0x10u + (ev->event_kind & 0x3fu)), handle, value,
                ev->payload, ev->payload_len, ev->detail, dlen);
}

void slime_runtime_db_site(const char *file, const char *func, uint32_t line, uint32_t col) {
    (void)file;
    (void)func;
    proto_tls_t *t = proto_tls_get();
    if (!t) return;
    t->site_line = line;
    t->site_col = col;
}

void slime_runtime_record_init(int argc, char **argv) {
    (void)argc;
    (void)argv;
    if (s_initialized) return;
    const char *mode = getenv("SLIME_PROTO_MODE");
    if (mode && strcmp(mode, "noop") == 0) s_mode = MODE_NOOP;
    else if (mode && strcmp(mode, "events") == 0) s_mode = MODE_EVENTS;
    else s_mode = MODE_BYTES;
    const char *trace = getenv("SLIME_PROTO_TRACE");
    s_trace_enabled = trace && trace[0] != '\0';
    atomic_store_explicit(&slime_record_enabled, 1, memory_order_release);
    atomic_store_explicit(&slime_record_events_active, 1, memory_order_release);
    atomic_store_explicit(&slime_record_heap_active, 0, memory_order_release);
    atexit(proto_atexit);
    s_initialized = 1;
    (void)proto_tls_get();
}

void slime_runtime_record_finish(int failed) {
    if (failed) s_failed = 1;
    proto_write_summary();
}

void slime_runtime_record_note_exit(int code) {
    if (code != 0) s_failed = 1;
}

void slime_runtime_record_tls_flush(void) {
    proto_tls_t *t = s_tls;
    if (t && s_mode != MODE_NOOP) {
        __atomic_store_n(&t->ring.published, t->ring.cursor, __ATOMIC_RELEASE);
    }
}

void slime_runtime_record_alloc(const void *ptr, uint64_t bytes) {
    (void)ptr;
    (void)bytes;
}

void slime_runtime_record_free_release(void *ptr) {
    free(ptr);
}

void slime_runtime_record_free(const void *ptr) {
    (void)ptr;
}

void slime_runtime_record_http_copy_batch(uint64_t ops, uint64_t bytes) {
    if (!ops || !bytes) return;
    proto_event(0x22u, ops, bytes, NULL, 0u, NULL, 0u);
}

void slime_runtime_record_http_copy(uint64_t bytes) {
    slime_runtime_record_http_copy_batch(1u, bytes);
}

void slime_runtime_record_net_accept(uint64_t handle) {
    proto_event(0x0bu, handle, 0u, NULL, 0u, NULL, 0u);
}

void slime_runtime_record_net_read(uint64_t handle, const uint8_t *buf, size_t n) {
    proto_event(0x04u, handle, n, buf, n, NULL, 0u);
}

void slime_runtime_record_net_write(uint64_t handle, const uint8_t *buf, size_t n) {
    proto_event(0x08u, handle, n, buf, n, NULL, 0u);
}

void slime_runtime_record_net_close(uint64_t handle) {
    proto_event(0x0cu, handle, 0u, NULL, 0u, NULL, 0u);
}

void slime_runtime_record_attach_db(uint64_t conn) {
    proto_event(0x0bu, conn, 0u, NULL, 0u, NULL, 0u);
    (void)slime_store_v1_set_native_recorder(conn, proto_on_store, NULL,
                                            1024u * 1024u, NULL, NULL);
}

static void proto_write_summary(void) {
    if (s_summary_written) return;
    s_summary_written = 1;
    proto_tls_t *t = s_tls;
    if (t && s_mode != MODE_NOOP) {
        __atomic_store_n(&t->ring.published, t->ring.cursor, __ATOMIC_RELEASE);
    }
    const char *trace_path = getenv("SLIME_PROTO_TRACE");
    if (s_trace_enabled && trace_path && trace_path[0]) {
        FILE *tf = fopen(trace_path, "wb");
        if (tf) {
            pthread_mutex_lock(&s_tls_mu);
            for (proto_tls_t *p = s_tls_head; p; p = p->next) {
                if (p->trace && p->trace_len) {
                    fwrite(p->trace, sizeof(uint32_t), p->trace_len, tf);
                }
            }
            pthread_mutex_unlock(&s_tls_mu);
            fclose(tf);
        }
    }
    uint64_t events = 0u, payload_bytes = 0u, ring_bytes = 0u, dropped = 0u;
    uint64_t wraps = 0u, kinds[PROTO_MAX_KINDS];
    memset(kinds, 0, sizeof(kinds));
    size_t threads = 0u;
    pthread_mutex_lock(&s_tls_mu);
    for (proto_tls_t *p = s_tls_head; p; p = p->next) {
        threads++;
        events += p->events;
        payload_bytes += p->payload_bytes;
        ring_bytes += p->ring_bytes;
        dropped += p->dropped;
        wraps += p->wraps;
        for (size_t i = 0; i < PROTO_MAX_KINDS; i++) kinds[i] += p->kinds[i];
    }
    pthread_mutex_unlock(&s_tls_mu);
    const char *out = getenv("SLIME_PROTO_OUT");
    FILE *f = out && out[0] ? fopen(out, "w") : NULL;
    if (!f) f = stderr;
    fprintf(f, "{\"prototype\":\"e03-per-core-ring\",\"mode\":\"%s\",\"failed\":%d,"
               "\"ring_bytes_per_thread\":%u,\"publish_every\":%u,\"threads\":%zu,"
               "\"events\":%llu,\"payload_bytes\":%llu,\"ring_bytes\":%llu,"
               "\"dropped\":%llu,\"wraps\":%llu,\"kinds\":{",
            mode_name(s_mode), s_failed, (unsigned)PROTO_RING_BYTES,
            (unsigned)E03_PUBLISH_EVERY, threads,
            (unsigned long long)events, (unsigned long long)payload_bytes,
            (unsigned long long)ring_bytes, (unsigned long long)dropped,
            (unsigned long long)wraps);
    int first = 1;
    for (size_t i = 0; i < PROTO_MAX_KINDS; i++) {
        if (!kinds[i]) continue;
        fprintf(f, "%s\"%02zu\":%llu", first ? "" : ",", i, (unsigned long long)kinds[i]);
        first = 0;
    }
    fprintf(f, "}}\n");
    if (f != stderr) fclose(f);
}
