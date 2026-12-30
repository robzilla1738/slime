#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
/*
 * Opt-in C11 runtime SLMRUN02 recorder bridge.
 * Staged and compiled ONLY when `slime build --record` / `--record-runtime` is set
 * (with `-DSLIME_STORE_RECORDING`). Default builds emit ZERO recorder symbols.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_record.h"
#ifndef SLIME_COMPILER_VERSION
#include "../slime-rt-c/slime_version.h"
#endif
#ifdef SLIME_CAP_DB_ACTIVE
#include "slime_store.h"
#endif

#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <sys/file.h>
#include <inttypes.h>
#include <pthread.h>
#include <stdint.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <time.h>
#include <unistd.h>
#include <sys/stat.h>

#define SLIME_REC_MAX_BYTES (16u * 1024u * 1024u)
/* The 64 MiB archive reader also reserves up to 16 MiB for its header. */
#define SLIME_REC_POLICY_MAX_BYTES (48u * 1024u * 1024u)
#define SLIME_REC_MAX_CONNS 64u
#define SLIME_REC_HTTP_CAP (64u * 1024u)

/* Frame builders run serially under s_rec_mu. A new frame can borrow the
 * unused tail of an earlier allocation. Published bytes never move.
 * A failed append poisons the entire frame, never a shorter valid history. */
typedef struct {
    char *data;
    size_t len, cap;
    int borrowed;
    enum { JSON_OK, JSON_OOM, JSON_BAD_SNAPSHOT } failed;
} json_buf;

/* Most appends fit the current frame. Keep the spill and allocation code
 * out of the serializers, which may inline dozens of these checks. */
static __attribute__((noinline, cold)) int json_grow(json_buf *b, size_t n) {
    if (n >= SIZE_MAX - b->len) { b->failed = JSON_OOM; return 0; }
    size_t need = b->len + n + 1;
    size_t cap = b->cap ? b->cap : 512;
    while (cap < need && cap <= SIZE_MAX / 2) cap *= 2;
    if (cap < need) cap = need;
    /* A borrowed tail need not be a power of two and cannot be resized.
     * Spill into private storage without modifying earlier frames. */
    char *data = b->borrowed ? malloc(cap) : realloc(b->data, cap);
    if (!data) { b->failed = JSON_OOM; return 0; }
    if (b->borrowed) {
        memcpy(data, b->data, b->len);
        b->borrowed = 0;
    }
    b->data = data;
    b->cap = cap;
    return 1;
}

static inline int json_reserve(json_buf *b, size_t n) {
    if (b->failed) return 0;
    /* len <= cap, including the zero-initialized builder. Reserve the NUL. */
    if (n < b->cap - b->len) return 1;
    return json_grow(b, n);
}

static void json_bytes(json_buf *b, const char *s, size_t n) {
    if (!n || !json_reserve(b, n)) return;
    memcpy(b->data + b->len, s, n);
    b->len += n;
}

static void json_text(json_buf *b, const char *s) {
    json_bytes(b, s, strlen(s));
}

static void json_char(json_buf *b, char c) {
    if (json_reserve(b, 1)) b->data[b->len++] = c;
}

static void json_uint(json_buf *b, uint64_t x) {
    char digits[20], *end = digits + sizeof(digits), *p = end;
    static const char pairs[] =
        "0001020304050607080910111213141516171819"
        "2021222324252627282930313233343536373839"
        "4041424344454647484950515253545556575859"
        "6061626364656667686970717273747576777879"
        "8081828384858687888990919293949596979899";
    if (x < 10) {
        json_char(b, (char)('0' + x));
        return;
    }
    while (x >= 100) {
        p -= 2;
        memcpy(p, pairs + 2 * (x % 100), 2);
        x /= 100;
    }
    if (x < 10) *--p = (char)('0' + x);
    else {
        p -= 2;
        memcpy(p, pairs + 2 * x, 2);
    }
    json_bytes(b, p, (size_t)(end - p));
}

static void json_int(json_buf *b, int64_t x) {
    if (x < 0) json_char(b, '-');
    json_uint(b, x < 0 ? 0u - (uint64_t)x : (uint64_t)x);
}

static void json_format(json_buf *b, const char *format, ...)
    __attribute__((format(printf, 2, 3)));

static void json_format(json_buf *b, const char *format, ...) {
    if (!json_reserve(b, 64)) return;
    for (;;) {
        size_t available = b->cap - b->len;
        va_list args;
        va_start(args, format);
        int n = vsnprintf(b->data + b->len, available, format, args);
        va_end(args);
        if (n < 0) { b->failed = JSON_OOM; return; }
        if ((size_t)n < available) { b->len += (size_t)n; return; }
        if (!json_reserve(b, (size_t)n)) return;
    }
}

static char *json_finish(json_buf *b) {
    if (!json_reserve(b, 0)) {
        if (!b->borrowed) free(b->data);
        return NULL;
    }
    b->data[b->len] = '\0';
    return b->data;
}

static uint64_t fnv1a64_update(uint64_t h, const uint8_t *data, size_t len) {
    for (size_t i = 0; i < len; i++) {
        h ^= (uint64_t)data[i];
        h *= 0x00000100000001b3ULL;
    }
    return h;
}

static uint64_t fnv1a64(const uint8_t *data, size_t len) {
    return fnv1a64_update(0xcbf29ce484222325ULL, data, len);
}

#ifdef SLIME_CAP_DB_ACTIVE
static uint16_t rd_u16_le(const uint8_t *p) {
    return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}

static uint32_t rd_u32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8)
        | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint64_t rd_u64_le(const uint8_t *p) {
    uint64_t v = 0u;
    for (int i = 0; i < 8; i++) v |= ((uint64_t)p[i] << (i * 8));
    return v;
}
#endif

static void put_u16_le(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
}

static void put_u32_le(uint8_t *p, uint32_t v) {
    for (int i = 0; i < 4; i++) p[i] = (uint8_t)((v >> (i * 8)) & 0xffu);
}

static void put_u64_le(uint8_t *p, uint64_t v) {
    for (int i = 0; i < 8; i++) p[i] = (uint8_t)((v >> (i * 8)) & 0xffu);
}

static uint64_t mono_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0u;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static const char *const k_mandatory_deny[] = {
    "authorization", "proxy-authorization", "cookie", "set-cookie",
    "password", "passwd", "passphrase", "secret", "client_secret",
    "api_key", "apikey", "x-api-key", "token", "access_token",
    "refresh_token", "id_token", "bearer", "credential", "credentials",
    "payment", "payment_method", "card_number", "card", "pan",
    "cvv", "cvc", "expiry", "iban", "routing_number", "account_number",
    "ssn", "private_key", NULL
};

typedef struct {
    uint64_t seq;
    uint16_t kind;
    int borrowed;
    char *json;
    size_t len;
} rec_frame_t;

static pthread_mutex_t s_life_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_mutex_t s_pub_mu = PTHREAD_MUTEX_INITIALIZER;
#ifdef SLIME_CAP_DB_ACTIVE
static int s_pub_active = 0;
#endif
static int s_rec_enabled = 0;
static int s_rec_flushed = 0;
static int s_rec_mode = 0; /* 0=off, 1=failed, 2=all */
static _Atomic int s_rec_failed = 0;
static int s_rec_complete = 1;
static _Atomic uint64_t s_rec_dropped_events = 0u;
static _Atomic uint64_t s_rec_dropped_bytes = 0u;
static uint64_t s_rec_seq = 1u;
static size_t s_rec_bytes = 0u;
static int s_retention_enabled = 0;
static size_t s_retention_limit = 0;
/* Also probed by the heap observer and store while holding their own
 * locks. Never acquire the recorder mutex from a preupdate hook. */
static atomic_bool s_frame_full;
/* Inline fast-path gates read by LLVM IR and capability bridges.
 * slime_record_enabled: 1 iff recording was initialized (active or full).
 * slime_record_events_active: 1 iff recording is enabled and not saturated.
 * slime_record_heap_active: 1 iff enabled, not saturated, and heap is valid. */
_Atomic uint8_t slime_record_enabled = 0;
_Atomic uint8_t slime_record_events_active = 0;
_Atomic uint8_t slime_record_heap_active = 0;

/* Lossless bounded slab queue feeding one dedicated encoder thread.
 * Producers only copy compact raw events and batch heap ops in TLS. */
enum {
    REC_SLAB_BYTES = 65536u,
    REC_SLAB_MAX_CAP = 256u, /* 16 MiB lazy ceiling */
    REC_TLS_RAW_BYTES = 65536u,
    REC_OP_NONE = 0u,
    REC_OP_HEAP_BATCH = 1u,
    REC_OP_HTTP_COPY = 2u,
    REC_OP_NET_ACCEPT = 3u,
    REC_OP_NET_READ = 4u,
    REC_OP_NET_WRITE = 5u,
    REC_OP_NET_CLOSE = 6u,
    REC_OP_STORE = 7u,
    REC_OP_ATTACH_DB = 8u,
    REC_OP_FINISH = 9u,
    REC_OP_HEAP_INVALID = 10u,
    REC_OP_FREE = 11u,
};

typedef struct {
    uint64_t hi, lo;
} rec_u128_t;

#ifdef SLIME_RECORD_HEAP
static inline rec_u128_t u128_add(rec_u128_t a, uint64_t b) {
    uint64_t lo = a.lo + b;
    return (rec_u128_t){a.hi + (lo < a.lo ? 1u : 0u), lo};
}

static inline rec_u128_t u128_add128(rec_u128_t a, rec_u128_t b) {
    uint64_t lo = a.lo + b.lo;
    uint64_t carry = lo < a.lo ? 1u : 0u;
    return (rec_u128_t){a.hi + b.hi + carry, lo};
}

static inline int u128_delta_u64(rec_u128_t now, rec_u128_t start, uint64_t *out) {
    uint64_t borrow = now.lo < start.lo ? 1u : 0u;
    if (now.hi - start.hi - borrow != 0u) return 0;
    *out = now.lo - start.lo;
    return 1;
}

static inline size_t rec_ptr_hash(uint64_t ptr) {
    uint64_t k = ptr >> 3;
    return (size_t)(k ^ (k >> 16) ^ (k >> 32));
}
#endif

#define REC_TLS_LIVE_CAP 256u
#define REC_TLS_LIVE_MAX 128u
#define REC_TLS_FREE_CAP 256u
#define REC_TLS_DROP_BATCH 64u

typedef struct {
    uint64_t peak_over_entry;
    uint64_t transient_allocs;
    uint64_t transient_bytes_hi;
    uint64_t transient_bytes_lo;
} rec_heap_summary_t;

typedef struct {
    uint64_t ptr;
    uint64_t bytes;
} rec_live_slot_t;

/* Per-thread live-set cancels same-thread alloc+free pairs before libc free()
 * can hand the address to another thread. Missed frees batch in free_q[] and
 * flush REC_OP_FREE strictly before calling libc free() outside s_q_mu. */
typedef struct {
    uint64_t epoch;
    size_t raw_used;
    uint8_t *raw;
    uint64_t drop_ev;
    uint64_t drop_by;
    uint32_t live_n;
    uint64_t local_live;
    uint64_t local_peak;
    uint64_t transient_allocs;
    rec_u128_t transient_bytes;
#ifdef SLIME_RECORD_HEAP
    uint32_t free_n;
    void *free_q[REC_TLS_FREE_CAP];
#endif
    uint64_t live_mask[4]; /* 256-bit occupancy mask for live[] */
    rec_live_slot_t live[REC_TLS_LIVE_CAP];
} rec_tls_t;

static inline int rec_tls_has_heap(const rec_tls_t *t) {
    return t && (t->live_n != 0u || t->transient_allocs != 0u || t->local_peak != 0u);
}

static inline int rec_tls_has_free_q(const rec_tls_t *t) {
#ifdef SLIME_RECORD_HEAP
    return t && t->free_n != 0u;
#else
    (void)t;
    return 0;
#endif
}

static inline int rec_tls_has_any(const rec_tls_t *t) {
    return t && (t->raw_used != 0u || rec_tls_has_heap(t) || rec_tls_has_free_q(t));
}

static inline void rec_flush_drops_tls(rec_tls_t *t) {
    if (!t || (!t->drop_ev && !t->drop_by)) return;
    atomic_fetch_add_explicit(&s_rec_dropped_events, t->drop_ev, memory_order_relaxed);
    atomic_fetch_add_explicit(&s_rec_dropped_bytes, t->drop_by, memory_order_relaxed);
    t->drop_ev = 0u;
    t->drop_by = 0u;
}

static inline void rec_release_ptrs(void **ptrs, uint32_t n) {
    for (uint32_t i = 0u; i < n; i++) free(ptrs[i]);
}

static void rec_tls_reset_heap(rec_tls_t *t) {
    if (t->live_n) {
        for (size_t wi = 0u; wi < 4u; wi++) {
            uint64_t w = t->live_mask[wi];
            while (w) {
                unsigned bit = (unsigned)__builtin_ctzll(w);
                w &= w - 1u;
                t->live[(wi << 6) | bit].ptr = 0u;
            }
            t->live_mask[wi] = 0u;
        }
    }
    t->live_n = 0u;
    t->local_live = 0u;
    t->local_peak = 0u;
    t->transient_allocs = 0u;
    t->transient_bytes = (rec_u128_t){0u, 0u};
}

#ifdef SLIME_RECORD_HEAP
static inline size_t rec_pack_live_slots(rec_tls_t *t, uint8_t *dst) {
    if (t->live_n == 0u) return 0u;
    size_t cnt = 0u;
    for (size_t wi = 0u; wi < 4u; wi++) {
        uint64_t w = t->live_mask[wi];
        while (w && cnt < REC_TLS_LIVE_MAX) {
            unsigned bit = (unsigned)__builtin_ctzll(w);
            w &= w - 1u;
            size_t idx = (wi << 6) | bit;
            memcpy(dst + cnt * sizeof(rec_live_slot_t), &t->live[idx], sizeof(rec_live_slot_t));
            t->live[idx].ptr = 0u;
            cnt++;
        }
        t->live_mask[wi] = 0u;
    }
    t->live_n = 0u;
    return cnt;
}
#endif

typedef struct rec_slab {
    struct rec_slab *next;
    size_t used;
    size_t cap;
    int oversized;
    _Alignas(8) uint8_t data[];
} rec_slab_t;

typedef struct {
    uint8_t op;
    uint8_t flags;
    uint16_t event_kind;
    uint32_t len1;
    uint32_t len2;
    uint32_t pad;
    uint64_t handle;
    uint64_t ns;
} rec_ev_hdr_t;

typedef struct {
    uint64_t conn, tx, stmt, changes, schema_version, user_version;
    int32_t db_err, sqlite_ext_err;
    uint32_t line, col;
    const char *file, *func;
} rec_store_meta_t;

static pthread_mutex_t s_q_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t s_q_not_empty = PTHREAD_COND_INITIALIZER;
static pthread_cond_t s_q_not_full = PTHREAD_COND_INITIALIZER;
static pthread_cond_t s_q_flush_cv = PTHREAD_COND_INITIALIZER;
static rec_slab_t *s_q_free = NULL;
static rec_slab_t *s_q_cur = NULL;
static rec_slab_t *s_q_head = NULL;
static rec_slab_t *s_q_tail = NULL;
static size_t s_q_max_slabs = REC_SLAB_MAX_CAP;
static size_t s_q_alloc_slabs = 0u;
static size_t s_q_queued_bytes = 0u;
static size_t s_q_watermark_bytes = 8u * 1024u * 1024u;
static int s_q_woken = 0;
static int s_q_active = 0;
static int s_q_stop = 0;
static uint64_t s_q_flush_req = 0u;
static uint64_t s_q_flush_done = 0u;
static _Atomic uint64_t s_q_epoch = 0u;
static pthread_t s_enc_thread;
static int s_enc_running = 0;
static pthread_once_t s_atexit_once = PTHREAD_ONCE_INIT;
static _Thread_local rec_tls_t *s_tls_ptr = NULL;

static void rec_flush_tls_locked(rec_tls_t *t, void **out_free, uint32_t *out_free_n);
static int rec_stage_heap_in_tls_extra(rec_tls_t *t, size_t extra);
static void rec_sync_queue_limits(size_t budget) {
    size_t cap_bytes = budget < (16u * 1024u * 1024u) ? budget : (16u * 1024u * 1024u);
    size_t max_slabs = (cap_bytes + REC_SLAB_BYTES - 1u) / REC_SLAB_BYTES;
    if (max_slabs < 2u) max_slabs = 2u;
    if (max_slabs > REC_SLAB_MAX_CAP) max_slabs = REC_SLAB_MAX_CAP;
    /* Keep compact binary slabs buffered during active serving until the frame
     * budget is reached (or idle/shutdown drain), avoiding mid-request JSON
     * encoding and heap/malloc contention while still redacting before disk. */
    size_t wm = cap_bytes;
    if (wm < REC_SLAB_BYTES) wm = REC_SLAB_BYTES;
    pthread_mutex_lock(&s_q_mu);
    s_q_max_slabs = max_slabs;
    s_q_watermark_bytes = wm;
    pthread_mutex_unlock(&s_q_mu);
}
static pthread_once_t s_tls_once = PTHREAD_ONCE_INIT;
static pthread_key_t s_tls_key;
static void rec_tls_destroy(void *arg) {
    rec_tls_t *t = (rec_tls_t *)arg;
    if (!t) return;
    s_tls_ptr = NULL;
    if (t->epoch == atomic_load_explicit(&s_q_epoch, memory_order_acquire)) {
        rec_flush_drops_tls(t);
    } else {
        t->drop_ev = 0u;
        t->drop_by = 0u;
    }
    void *to_free[REC_TLS_FREE_CAP];
    uint32_t free_n = 0u;
    if (rec_tls_has_any(t)) {
        pthread_mutex_lock(&s_q_mu);
        rec_flush_tls_locked(t, to_free, &free_n);
        pthread_mutex_unlock(&s_q_mu);
        rec_release_ptrs(to_free, free_n);
    }
    free(t->raw);
    free(t);
}
static void init_tls_key(void) { (void)pthread_key_create(&s_tls_key, rec_tls_destroy); }
static __attribute__((noinline, cold)) rec_tls_t *rec_tls_ensure_slow(uint64_t epoch) {
    rec_tls_t *t = s_tls_ptr;
    if (t) {
        t->drop_ev = 0u;
        t->drop_by = 0u;
        t->raw_used = 0u;
        rec_tls_reset_heap(t);
#ifdef SLIME_RECORD_HEAP
        if (t->free_n != 0u) {
            void *to_free[REC_TLS_FREE_CAP];
            uint32_t n = t->free_n;
            memcpy(to_free, t->free_q, (size_t)n * sizeof(void *));
            t->free_n = 0u;
            rec_release_ptrs(to_free, n);
        }
#endif
        t->epoch = epoch;
        return t;
    }
    (void)pthread_once(&s_tls_once, init_tls_key);
    t = (rec_tls_t *)calloc(1u, sizeof(rec_tls_t));
    if (!t) return NULL;
    t->epoch = epoch;
    s_tls_ptr = t;
    (void)pthread_setspecific(s_tls_key, t);
    return t;
}
static inline rec_tls_t *rec_tls_ensure(uint64_t epoch) {
    rec_tls_t *t = s_tls_ptr;
    if (__builtin_expect(t != NULL && t->epoch == epoch, 1)) return t;
    return rec_tls_ensure_slow(epoch);
}
static void rec_enqueue(
    uint8_t op, uint8_t flags, uint16_t event_kind, uint64_t handle, uint64_t ns,
    const rec_store_meta_t *meta, const void *p1, size_t len1, const void *p2, size_t len2);
static void rec_drain_encoder(void);

static bool recording_full(void) {
    return atomic_load_explicit(&s_frame_full, memory_order_relaxed);
}
static inline void sync_heap_active_locked(int enabled, int full, int invalid) {
    atomic_store_explicit(&slime_record_heap_active,
                          (uint8_t)(enabled && !full && !invalid),
                          memory_order_release);
}
#if defined(__linux__) && defined(PTHREAD_MUTEX_ADAPTIVE_NP)
static inline void init_adaptive_mutex(pthread_mutex_t *mu) {
    pthread_mutexattr_t attr;
    if (pthread_mutexattr_init(&attr) == 0) {
        pthread_mutexattr_settype(&attr, PTHREAD_MUTEX_ADAPTIVE_NP);
        pthread_mutex_init(mu, &attr);
        pthread_mutexattr_destroy(&attr);
    }
}
#endif
static size_t s_frame_budget = SLIME_REC_MAX_BYTES;
static size_t s_event_budget = SIZE_MAX;
static char s_out_path[1024];
static char s_incomplete_reason[128];
/* A synchronous database callback has no connection ID. If requests
 * overlap, don't assign any shared work to the last arrival. */
static size_t s_active_requests;
static _Atomic size_t s_active_requests_atomic = 0u;
static inline void sync_active_requests_locked(void) {
    atomic_store_explicit(&s_active_requests_atomic, s_active_requests, memory_order_release);
}
static inline int rec_full_quiesced(void) {
    return recording_full()
        && atomic_load_explicit(&s_active_requests_atomic, memory_order_acquire) == 0u;
}
static const char *s_sole_request;
static int s_saw_http = 0;
static uint64_t s_http_req_counter = 0u;

typedef struct rec_conn {
    struct rec_conn *next;
    int pipeline_ok, pipelined, overlapping_tail;
    int used;
    uint64_t handle;
    uint8_t *rx;
    size_t rx_len;
    size_t rx_cap;
    int rx_overflow;
    int req_emitted;
    int active;
    int reusable;
    int private_target;
    int peer_eof;
    uint8_t *tx;
    size_t tx_len;
    size_t tx_cap;
    int tx_overflow;
    int resp_emitted;
    char req_id[128];
#ifdef SLIME_RECORD_HEAP
    size_t heap_index; /* One-based. Zero means outside a measured interval. */
    uint64_t heap_start;
    uint64_t heap_count_start, copy_ops_start_hi, copy_ops_start_lo;
    uint64_t heap_bytes_start_hi, heap_bytes_start_lo;
    uint64_t copy_bytes_start_hi, copy_bytes_start_lo;
    int heap_overflow;
    int has_retired_snap;
    uint64_t r_copy_ops, r_copy_bytes, r_count, r_bytes, r_peak, r_start, r_live_end, r_new_peak, r_new_live;
    int r_has_copy, r_has_heap;
#endif
} rec_conn_t;

static rec_conn_t s_conns[SLIME_REC_MAX_CONNS];
/* Extra pending exchanges share a bounded pool. Only the connection at
 * the front of each FIFO owns receive and transmit buffers. */
#define SLIME_REC_MAX_PENDING 64u
static rec_conn_t s_pending[SLIME_REC_MAX_PENDING];

#ifdef SLIME_RECORD_HEAP
/* Requested bytes between LLVM __slime_alloc and __slime_free events.
 * No malloc headers or offsets: an owned buffer from a foreign allocator
 * compatible with free() can still be dropped by Slime. Recorder metadata,
 * C runtime allocations and allocator padding are outside this scope.
 * Each overlapping interval sees all process-wide events without attempting
 * to attribute them to a task. */
typedef struct {
    const void *ptr;
    uint64_t bytes;
    uint64_t birth_epoch;
} heap_slot_t;

#define HEAP_INIT_CAP 4096u
static heap_slot_t *s_heap_tab;
static size_t s_heap_cap;
static size_t s_heap_used;
static pthread_mutex_t s_heap_mu = PTHREAD_MUTEX_INITIALIZER;
static uint64_t s_heap_epoch; /* advances once per measured request start */
static uint64_t s_heap_live;
static uint64_t s_global_alloc_count;
static rec_u128_t s_global_alloc_bytes;
static rec_u128_t s_global_copy_ops;
static rec_u128_t s_global_copy_bytes;
static int s_heap_invalid;

/* Compact L1-hot window metadata parallel to s_heap_windows[], guarded by s_heap_mu. */
typedef struct {
    uint64_t new_live;
    uint64_t new_peak;
    uint64_t peak;
    uint64_t start_epoch;
} heap_win_t;

static rec_conn_t *s_heap_windows[SLIME_REC_MAX_CONNS + SLIME_REC_MAX_PENDING];
static heap_win_t s_win_state[SLIME_REC_MAX_CONNS + SLIME_REC_MAX_PENDING];
static size_t s_window_count;

static inline size_t heap_hash(const void *ptr) {
    uint64_t k = (uint64_t)(uintptr_t)ptr >> 3;
    return (size_t)(k ^ (k >> 16) ^ (k >> 32));
}

static void retire_window_locked(rec_conn_t *c) {
    if (!c->heap_index) return;
    size_t idx = c->heap_index - 1u;
    size_t last_idx = --s_window_count;
    rec_conn_t *last = s_heap_windows[last_idx];
    s_heap_windows[idx] = last;
    s_win_state[idx] = s_win_state[last_idx];
    last->heap_index = c->heap_index;
    c->heap_index = 0u;
}

static int heap_grow_locked(void) {
    size_t ncap = s_heap_cap ? (s_heap_cap * 2u) : HEAP_INIT_CAP;
    if (ncap < s_heap_cap || ncap > SIZE_MAX / sizeof(heap_slot_t)) return 0;
    heap_slot_t *ntab = (heap_slot_t *)calloc(ncap, sizeof(heap_slot_t));
    if (!ntab) return 0;
    size_t nmask = ncap - 1u;
    for (size_t i = 0; i < s_heap_cap; ++i) {
        if (!s_heap_tab[i].ptr) continue;
        size_t j = heap_hash(s_heap_tab[i].ptr) & nmask;
        while (ntab[j].ptr) j = (j + 1u) & nmask;
        ntab[j] = s_heap_tab[i];
    }
    free(s_heap_tab);
    s_heap_tab = ntab;
    s_heap_cap = ncap;
    return 1;
}

static void heap_clear_locked(void) {
    free(s_heap_tab);
    s_heap_tab = NULL;
    s_heap_cap = 0u;
    s_heap_used = 0u;
}

static void enc_heap_invalidate_locked(void) {
    s_heap_invalid = 1;
    sync_heap_active_locked(s_rec_enabled, recording_full(), 1);
    heap_clear_locked();
}

static void enc_alloc(const void *ptr, uint64_t bytes) {
    if (!s_rec_enabled || recording_full() || s_heap_invalid) return;
    if (!ptr || bytes > UINT64_MAX - s_heap_live) { enc_heap_invalidate_locked(); return; }
    if (!s_heap_tab || (s_heap_used + 1u) * 2u > s_heap_cap) {
        if (!heap_grow_locked()) { enc_heap_invalidate_locked(); return; }
    }
    size_t mask = s_heap_cap - 1u;
    size_t i = heap_hash(ptr) & mask;
    while (s_heap_tab[i].ptr) {
        /* Reuse of an outstanding address means a free escaped the observer.
         * Never guess its size or keep reporting after metadata loss. */
        if (s_heap_tab[i].ptr == ptr) { enc_heap_invalidate_locked(); return; }
        i = (i + 1u) & mask;
    }
    s_heap_tab[i] = (heap_slot_t){ptr, bytes, s_heap_epoch};
    s_heap_used++;
    s_heap_live += bytes;
    s_global_alloc_count++;
    s_global_alloc_bytes = u128_add(s_global_alloc_bytes, bytes);
    if (s_window_count == 1u) {
        heap_win_t *w = &s_win_state[0];
        if (bytes > UINT64_MAX - w->new_live) {
            s_heap_windows[0]->heap_overflow = 1;
            retire_window_locked(s_heap_windows[0]);
        } else {
            w->new_live += bytes;
            if (w->new_peak < w->new_live) w->new_peak = w->new_live;
            if (w->peak < s_heap_live) w->peak = s_heap_live;
        }
    } else if (s_window_count > 1u) {
        for (size_t k = s_window_count; k > 0u; --k) {
            heap_win_t *w = &s_win_state[k - 1u];
            if (bytes > UINT64_MAX - w->new_live) {
                s_heap_windows[k - 1u]->heap_overflow = 1;
                retire_window_locked(s_heap_windows[k - 1u]);
                continue;
            }
            w->new_live += bytes;
            if (w->new_peak < w->new_live) w->new_peak = w->new_live;
            if (w->peak < s_heap_live) w->peak = s_heap_live;
        }
    }
}

static void enc_free(const void *ptr) {
    if (!s_rec_enabled || recording_full() || s_heap_invalid || !s_heap_tab || !ptr) return;
    size_t mask = s_heap_cap - 1u;
    size_t i = heap_hash(ptr) & mask;
    while (s_heap_tab[i].ptr && s_heap_tab[i].ptr != ptr) i = (i + 1u) & mask;
    if (s_heap_tab[i].ptr) {
        uint64_t bytes = s_heap_tab[i].bytes;
        uint64_t birth = s_heap_tab[i].birth_epoch;
        s_heap_live -= bytes;
        if (s_window_count == 1u) {
            if (birth >= s_win_state[0].start_epoch) s_win_state[0].new_live -= bytes;
        } else if (s_window_count > 1u) {
            for (size_t k = s_window_count; k > 0u; --k) {
                heap_win_t *w = &s_win_state[k - 1u];
                if (birth >= w->start_epoch) w->new_live -= bytes;
            }
        }
        /* Backward-shift deletion avoids tombstones and keeps probes short. */
        size_t hole = i;
        for (size_t j = (hole + 1u) & mask; s_heap_tab[j].ptr; j = (j + 1u) & mask) {
            size_t ideal = heap_hash(s_heap_tab[j].ptr) & mask;
            if (((j - ideal) & mask) >= ((j - hole) & mask)) {
                s_heap_tab[hole] = s_heap_tab[j];
                hole = j;
            }
        }
        s_heap_tab[hole].ptr = NULL;
        s_heap_used--;
    }
}

static void enc_http_copy_batch(uint64_t ops, uint64_t bytes) {
    if (!ops || !bytes || !s_rec_enabled || recording_full()) return;
    s_global_copy_ops = u128_add(s_global_copy_ops, ops);
    s_global_copy_bytes = u128_add(s_global_copy_bytes, bytes);
}

static void enc_heap_batch(const rec_heap_summary_t *sum, const rec_live_slot_t *live, size_t cnt) {
    if (!s_rec_enabled || recording_full() || s_heap_invalid) return;
    if (sum->peak_over_entry > UINT64_MAX - s_heap_live) {
        enc_heap_invalidate_locked();
        return;
    }
    uint64_t peak_live = s_heap_live + sum->peak_over_entry;
    if (s_window_count == 1u) {
        heap_win_t *w = &s_win_state[0];
        if (sum->peak_over_entry > UINT64_MAX - w->new_live) {
            s_heap_windows[0]->heap_overflow = 1;
            retire_window_locked(s_heap_windows[0]);
        } else {
            uint64_t peak_new = w->new_live + sum->peak_over_entry;
            if (w->new_peak < peak_new) w->new_peak = peak_new;
            if (w->peak < peak_live) w->peak = peak_live;
        }
    } else if (s_window_count > 1u) {
        for (size_t k = s_window_count; k > 0u; --k) {
            heap_win_t *w = &s_win_state[k - 1u];
            if (sum->peak_over_entry > UINT64_MAX - w->new_live) {
                s_heap_windows[k - 1u]->heap_overflow = 1;
                retire_window_locked(s_heap_windows[k - 1u]);
                continue;
            }
            uint64_t peak_new = w->new_live + sum->peak_over_entry;
            if (w->new_peak < peak_new) w->new_peak = peak_new;
            if (w->peak < peak_live) w->peak = peak_live;
        }
    }
    s_global_alloc_count += sum->transient_allocs;
    s_global_alloc_bytes = u128_add128(
        s_global_alloc_bytes,
        (rec_u128_t){sum->transient_bytes_hi, sum->transient_bytes_lo});
    for (size_t i = 0u; i < cnt; i++) {
        enc_alloc((const void *)(uintptr_t)live[i].ptr, live[i].bytes);
    }
}

void slime_runtime_record_tls_flush(void) {
    if (!atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    rec_tls_t *t = s_tls_ptr;
    if (rec_tls_has_any(t)) {
        rec_enqueue(REC_OP_NONE, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
    }
}

void slime_runtime_record_alloc(const void *ptr, uint64_t bytes) {
    if (!atomic_load_explicit(&slime_record_heap_active, memory_order_relaxed)) return;
    uint64_t p = (uint64_t)(uintptr_t)ptr;
    if (!p) {
        atomic_store_explicit(&slime_record_heap_active, 0, memory_order_release);
        rec_enqueue(REC_OP_HEAP_INVALID, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
        return;
    }
    uint64_t epoch = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
    rec_tls_t *t = rec_tls_ensure(epoch);
    if (!t) {
        atomic_store_explicit(&slime_record_heap_active, 0, memory_order_release);
        rec_enqueue(REC_OP_HEAP_INVALID, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
        return;
    }
    if (bytes > UINT64_MAX - t->local_live) {
        atomic_store_explicit(&slime_record_heap_active, 0, memory_order_release);
        rec_enqueue(REC_OP_HEAP_INVALID, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
        return;
    }
    if (t->live_n >= REC_TLS_LIVE_MAX) {
        if (!t->raw || !rec_stage_heap_in_tls_extra(t, 0u)) {
            rec_enqueue(REC_OP_NONE, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
            if (!atomic_load_explicit(&slime_record_heap_active, memory_order_relaxed)) return;
        }
    }
    size_t mask = REC_TLS_LIVE_CAP - 1u;
    size_t i = rec_ptr_hash(p) & mask;
    while (t->live[i].ptr) {
        if (t->live[i].ptr == p) {
            atomic_store_explicit(&slime_record_heap_active, 0, memory_order_release);
            rec_enqueue(REC_OP_HEAP_INVALID, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
            return;
        }
        i = (i + 1u) & mask;
    }
    t->live[i] = (rec_live_slot_t){.ptr = p, .bytes = bytes};
    t->live_mask[i >> 6] |= (1ULL << (i & 63u));
    t->live_n++;
    t->local_live += bytes;
    if (t->local_peak < t->local_live) t->local_peak = t->local_live;
}

void slime_runtime_record_free_release(void *ptr) {
    if (!ptr) return;
    if (!atomic_load_explicit(&slime_record_heap_active, memory_order_relaxed)) {
        free(ptr);
        return;
    }
    uint64_t epoch = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
    rec_tls_t *t = s_tls_ptr;
    uint64_t p = (uint64_t)(uintptr_t)ptr;
    if (t && t->epoch == epoch && t->live_n != 0u) {
        size_t mask = REC_TLS_LIVE_CAP - 1u;
        size_t i = rec_ptr_hash(p) & mask;
        while (t->live[i].ptr && t->live[i].ptr != p) i = (i + 1u) & mask;
        if (t->live[i].ptr == p) {
            uint64_t bytes = t->live[i].bytes;
            size_t hole = i;
            for (size_t j = (hole + 1u) & mask; t->live[j].ptr; j = (j + 1u) & mask) {
                size_t ideal = rec_ptr_hash(t->live[j].ptr) & mask;
                if (((j - ideal) & mask) >= ((j - hole) & mask)) {
                    t->live[hole] = t->live[j];
                    hole = j;
                }
            }
            t->live[hole].ptr = 0u;
            t->live_mask[hole >> 6] &= ~(1ULL << (hole & 63u));
            t->live_n--;
            t->local_live -= bytes;
            t->transient_allocs++;
            t->transient_bytes = u128_add(t->transient_bytes, bytes);
            free(ptr);
            return;
        }
    }
    t = rec_tls_ensure(epoch);
    if (t && !t->raw) t->raw = (uint8_t *)malloc(REC_TLS_RAW_BYTES);
    /* Stage REC_OP_FREE directly into t->raw after any pending TLS heap batch
     * so causal order and peak_live_bytes stay exact without acquiring s_q_mu;
     * libc free() waits in free_q[] until t->raw is flushed to s_q_cur. */
    if (t && t->raw && t->free_n < REC_TLS_FREE_CAP &&
        rec_stage_heap_in_tls_extra(t, sizeof(rec_ev_hdr_t))) {
        rec_ev_hdr_t h = {
            .op = REC_OP_FREE, .flags = 0u, .event_kind = 0u,
            .len1 = 0u, .len2 = 0u, .pad = 0u,
            .handle = p, .ns = 0u,
        };
        memcpy(t->raw + t->raw_used, &h, sizeof(h));
        t->raw_used += sizeof(h);
        t->free_q[t->free_n++] = ptr;
        if (t->free_n == REC_TLS_FREE_CAP) {
            rec_enqueue(REC_OP_NONE, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
        }
        return;
    }
    rec_enqueue(REC_OP_FREE, 0u, 0u, p, 0u, NULL, NULL, 0u, NULL, 0u);
    free(ptr);
}

void slime_runtime_record_free(const void *ptr) {
    if (!ptr || !atomic_load_explicit(&slime_record_heap_active, memory_order_relaxed)) return;
    uint64_t epoch = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
    rec_tls_t *t = s_tls_ptr;
    uint64_t p = (uint64_t)(uintptr_t)ptr;
    if (t && t->epoch == epoch && t->live_n != 0u) {
        size_t mask = REC_TLS_LIVE_CAP - 1u;
        size_t i = rec_ptr_hash(p) & mask;
        while (t->live[i].ptr && t->live[i].ptr != p) i = (i + 1u) & mask;
        if (t->live[i].ptr == p) {
            uint64_t bytes = t->live[i].bytes;
            size_t hole = i;
            for (size_t j = (hole + 1u) & mask; t->live[j].ptr; j = (j + 1u) & mask) {
                size_t ideal = rec_ptr_hash(t->live[j].ptr) & mask;
                if (((j - ideal) & mask) >= ((j - hole) & mask)) {
                    t->live[hole] = t->live[j];
                    hole = j;
                }
            }
            t->live[hole].ptr = 0u;
            t->live_mask[hole >> 6] &= ~(1ULL << (hole & 63u));
            t->live_n--;
            t->local_live -= bytes;
            t->transient_allocs++;
            t->transient_bytes = u128_add(t->transient_bytes, bytes);
            return;
        }
    }
    /* Not in this thread's live set: flush TLS + enqueue REC_OP_FREE strictly
     * before libc free() can hand this address to another thread. */
    rec_enqueue(REC_OP_FREE, 0u, 0u, p, 0u, NULL, NULL, 0u, NULL, 0u);
}

/* Only successful, nonempty copies into Http.parse_request owned fields.
 * These are transfer bytes, not allocations, and must never be added to RSS. */
void slime_runtime_record_http_copy_batch(uint64_t ops, uint64_t bytes) {
    if (!ops || !bytes ||
        !atomic_load_explicit(&slime_record_events_active, memory_order_relaxed)) return;
    rec_enqueue(REC_OP_HTTP_COPY, 0u, 0u, ops, bytes, NULL, NULL, 0u, NULL, 0u);
}

void slime_runtime_record_http_copy(uint64_t bytes) {
    slime_runtime_record_http_copy_batch(1u, bytes);
}

typedef struct {
    int has_copy, has_heap;
    uint64_t copy_ops, copy_bytes;
    uint64_t count, bytes, peak, start, live_end, new_peak, new_live;
} heap_snap_t;

static heap_snap_t conn_heap_snap_locked(const rec_conn_t *c) {
    if (!c->heap_index) {
        if (!c->has_retired_snap) return (heap_snap_t){0};
        return (heap_snap_t){
            .has_copy = c->r_has_copy, .has_heap = c->r_has_heap,
            .copy_ops = c->r_copy_ops, .copy_bytes = c->r_copy_bytes,
            .count = c->r_count, .bytes = c->r_bytes, .peak = c->r_peak,
            .start = c->r_start, .live_end = c->r_live_end,
            .new_peak = c->r_new_peak, .new_live = c->r_new_live,
        };
    }
    if (c->heap_overflow) return (heap_snap_t){0};
    uint64_t alloc_bytes = 0u;
    if (!u128_delta_u64(s_global_alloc_bytes, (rec_u128_t){c->heap_bytes_start_hi, c->heap_bytes_start_lo}, &alloc_bytes)) {
        /* Overflow retires the entire measurement interval (matching prior behavior). */
        return (heap_snap_t){0};
    }
    heap_snap_t s = {0};
    uint64_t copy_ops = 0u, copy_bytes = 0u;
    if (u128_delta_u64(s_global_copy_ops, (rec_u128_t){c->copy_ops_start_hi, c->copy_ops_start_lo}, &copy_ops) &&
        u128_delta_u64(s_global_copy_bytes, (rec_u128_t){c->copy_bytes_start_hi, c->copy_bytes_start_lo}, &copy_bytes)) {
        s.has_copy = 1;
        s.copy_ops = copy_ops;
        s.copy_bytes = copy_bytes;
    }
    if (!s_heap_invalid) {
        const heap_win_t *w = &s_win_state[c->heap_index - 1u];
        s.has_heap = 1;
        s.count = s_global_alloc_count - c->heap_count_start;
        s.bytes = alloc_bytes;
        s.peak = w->peak;
        s.start = c->heap_start;
        s.live_end = s_heap_live;
        s.new_peak = w->new_peak;
        s.new_live = w->new_live;
    }
    return s;
}

static void save_retired_snap_locked(rec_conn_t *c, const heap_snap_t *s) {
    c->has_retired_snap = 1;
    c->r_has_copy = s->has_copy;
    c->r_has_heap = s->has_heap;
    c->r_copy_ops = s->copy_ops;
    c->r_copy_bytes = s->copy_bytes;
    c->r_count = s->count;
    c->r_bytes = s->bytes;
    c->r_peak = s->peak;
    c->r_start = s->start;
    c->r_live_end = s->live_end;
    c->r_new_peak = s->new_peak;
    c->r_new_live = s->new_live;
}

static void write_heap_snap(json_buf *mem, const heap_snap_t *s) {
    if (s->has_copy) {
        json_text(mem, ",\"http_copies\":{\"operations\":"); json_uint(mem, s->copy_ops);
        json_text(mem, ",\"bytes\":"); json_uint(mem, s->copy_bytes);
        json_char(mem, '}');
    }
    if (!s->has_heap) return;
    json_text(mem, ",\"slime_heap\":{\"allocations\":"); json_uint(mem, s->count);
    json_text(mem, ",\"allocated_bytes\":"); json_uint(mem, s->bytes);
    json_text(mem, ",\"peak_live_bytes\":"); json_uint(mem, s->peak);
    json_text(mem, ",\"live_start_bytes\":"); json_uint(mem, s->start);
    json_text(mem, ",\"live_end_bytes\":"); json_uint(mem, s->live_end);
    json_text(mem, ",\"peak_new_live_bytes\":"); json_uint(mem, s->new_peak);
    json_text(mem, ",\"new_live_end_bytes\":"); json_uint(mem, s->new_live);
    json_char(mem, '}');
}
#endif

static char **s_extra_deny = NULL;
static size_t s_extra_deny_len = 0u;
static size_t s_extra_deny_cap = 0u;

static char **s_redacted_fields = NULL;
static size_t s_redacted_len = 0u;
static size_t s_redacted_cap = 0u;

static json_buf s_tail; /* borrows storage owned by a retained frame */
static rec_frame_t *s_frames = NULL;
static size_t s_frames_len = 0u;
static size_t s_frames_cap = 0u;

static int add_unique_str(char ***arr, size_t *len, size_t *cap, const char *s, size_t slen) {
    for (size_t i = 0; i < *len; i++) {
        if (strlen((*arr)[i]) == slen && strncasecmp((*arr)[i], s, slen) == 0) return 1;
    }
    if (*len == *cap) {
        size_t ncap = (*cap) ? (*cap * 2u) : 16u;
        char **na = (char **)realloc(*arr, ncap * sizeof(char *));
        if (!na) return 0;
        *arr = na;
        *cap = ncap;
    }
    char *tok = (char *)malloc(slen + 1u);
    if (!tok) return 0;
    for (size_t i = 0; i < slen; i++) tok[i] = (char)tolower((unsigned char)s[i]);
    tok[slen] = '\0';
    (*arr)[(*len)++] = tok;
    return 1;
}

static _Atomic uint64_t s_policy_gen = 1u;
static pthread_once_t s_deny_once = PTHREAD_ONCE_INIT;
static uint8_t s_lower_lut[256];

typedef struct {
    char *word;
    size_t len;
    uint16_t next;
} deny_rule_t;

typedef struct {
    uint64_t first_bits[4];
    uint16_t head[256];
    deny_rule_t *rules;
    size_t count;
    int fallback;
} deny_matcher_t;

static deny_matcher_t s_deny_matcher;

static void init_lower_lut(void) {
    s_lower_lut[0] = (uint8_t)' ';
    for (int i = 1; i < 256; i++) s_lower_lut[i] = (uint8_t)tolower(i);
}

static void clear_deny_matcher(deny_matcher_t *m) {
    for (size_t i = 0; i < m->count; i++) free(m->rules[i].word);
    free(m->rules);
    memset(m, 0, sizeof(*m));
}

static int add_deny_rule_entry(deny_matcher_t *m, const char *word, size_t *cap) {
    size_t len = strlen(word);
    if (!len || m->count >= UINT16_MAX) return 0;
    if (m->count == *cap) {
        size_t ncap = *cap ? (*cap * 2u) : 64u;
        deny_rule_t *nr = (deny_rule_t *)realloc(m->rules, ncap * sizeof(deny_rule_t));
        if (!nr) return 0;
        m->rules = nr;
        *cap = ncap;
    }
    char *copy = (char *)malloc(len + 1u);
    if (!copy) return 0;
    for (size_t i = 0; i < len; i++) copy[i] = (char)s_lower_lut[(unsigned char)word[i]];
    copy[len] = '\0';
    unsigned char first = (unsigned char)copy[0];
    size_t idx = m->count++;
    m->rules[idx] = (deny_rule_t){.word = copy, .len = len, .next = m->head[first]};
    m->head[first] = (uint16_t)(idx + 1u);
    m->first_bits[first >> 6] |= (UINT64_C(1) << (first & 63u));
    return 1;
}

static void rebuild_deny_matcher(void) {
    init_lower_lut();
    clear_deny_matcher(&s_deny_matcher);
    size_t cap = 0u;
    int ok = 1;
    for (size_t j = 0; ok && k_mandatory_deny[j]; j++) {
        ok = add_deny_rule_entry(&s_deny_matcher, k_mandatory_deny[j], &cap);
    }
    for (size_t j = 0; ok && j < s_extra_deny_len; j++) {
        if (s_extra_deny[j] && s_extra_deny[j][0]) {
            ok = add_deny_rule_entry(&s_deny_matcher, s_extra_deny[j], &cap);
        }
    }
    if (!ok) {
        clear_deny_matcher(&s_deny_matcher);
        s_deny_matcher.fallback = 1;
    }
    atomic_fetch_add_explicit(&s_policy_gen, 1u, memory_order_release);
}

static void init_deny_matcher_once(void) {
    rebuild_deny_matcher();
}

static void clear_strings_raw(char ***arr, size_t *len, size_t *cap) {
    for (size_t i = 0; i < *len; i++) free((*arr)[i]);
    free(*arr);
    *arr = NULL;
    *len = *cap = 0;
}

static void clear_strings(char ***arr, size_t *len, size_t *cap) {
    clear_strings_raw(arr, len, cap);
    if (arr == &s_extra_deny) rebuild_deny_matcher();
}

/* A bounded policy subset, not a general TOML parser. Consume every token.
 * Never start a recorder with a partially read list of denied fields. */
static const char *policy_space(const char *p, int multiline) {
    for (;;) {
        while (*p == ' ' || *p == '\t' || *p == '\r' || (multiline && *p == '\n')) p++;
        if (*p != '#') return p;
        while (*p && *p != '\n') p++;
        if (!multiline) return p;
    }
}

static const char *policy_deny_list(const char *p) {
    if (*p != '[') return NULL;
    p = policy_space(p + 1, 1);
    while (*p != ']') {
        if (*p != '"') return NULL;
        const char *start = ++p;
        while (*p != '"') {
            if ((unsigned char)*p < 32 || *p == '\\') return NULL;
            p++;
        }
        if (p == start) return NULL;
        if (!add_unique_str(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap,
                                    start, (size_t)(p - start))) return NULL;
        p = policy_space(p + 1, 1);
        if (*p == ']') break;
        if (*p != ',') return NULL;
        p = policy_space(p + 1, 1);
    }
    return p + 1;
}

static const char *policy_number(const char *p, size_t *value) {
    size_t n = 0;
    if (!isdigit((unsigned char)*p)) return NULL;
    for (;;) {
        size_t d = (size_t)(*p++ - '0');
        if (n > (SIZE_MAX - d) / 10u) return NULL;
        n = n * 10u + d;
        if (*p == '_') {
            ++p;
            if (!isdigit((unsigned char)*p)) return NULL;
        }
        if (!isdigit((unsigned char)*p)) break;
    }
    *value = n;
    return p;
}

/* The policy is immutable while recording. Only memoize public labels,
 * never a request body, field value or denied string. Compare every byte
 * on a hit so a hash collision cannot change the redaction decision. */
typedef struct { size_t len; char text[96]; } rec_label_t;
static rec_label_t s_public_labels[64];
static rec_label_t s_public_labels_cold[64];

static int parse_policy(const char *p) {
    memset(s_public_labels, 0, sizeof(s_public_labels));
    enum { MODE, BYTES, EVENTS, RETAINED, UNRELATED, SHARE, ALLOW, TARGET, DENY };
    static const char *const keys[] = {
        "mode", "max_bytes", "max_ring_events", "max_retained", "capture_unrelated",
        "allow_share", "allow_fields", "target_requests", "deny_fields", "redact_fields"
    };
    unsigned seen = 0;
    while (*(p = policy_space(p, 1))) {
        if (*p == '[') {
            if (!strncmp(p, "[record]", 8) || !strncmp(p, "[limits]", 8)) p += 8;
            else if (!strncmp(p, "[redaction]", 11)) p += 11;
            else return 0;
        } else {
            const char *key = p;
            while (isalpha((unsigned char)*p) || *p == '_') p++;
            size_t len = (size_t)(p - key);
            size_t i = 0;
            size_t count = sizeof(keys) / sizeof(keys[0]);
            while (i < count && (len != strlen(keys[i]) || memcmp(keys[i], key, len))) i++;
            if (i == count) return 0;
            if (i > DENY) i = DENY; /* legacy redact_fields alias */
            if (seen & (1u << i)) return 0;
            seen |= 1u << i;
            p = policy_space(p, 0);
            if (*p != '=') return 0;
            p = policy_space(p + 1, 0);
            if (i == MODE) {
                if (!strncmp(p, "\"all\"", 5)) { s_rec_mode = 2; p += 5; }
                else if (!strncmp(p, "\"failed\"", 8)) { s_rec_mode = 1; p += 8; }
                else if (!strncmp(p, "\"off\"", 5)) { s_rec_mode = 0; p += 5; }
                else return 0;
            } else if (i <= RETAINED) {
                size_t n;
                p = policy_number(p, &n);
                if (!p) return 0;
                if (i == BYTES) {
                    if (n > SLIME_REC_POLICY_MAX_BYTES) {
                        fputs("slime: max_bytes exceeds 48 MiB native recording limit\n", stderr);
                        return 0;
                    }
                    s_frame_budget = n;
                    rec_sync_queue_limits(n);
                }
                if (i == EVENTS) s_event_budget = n;
                if (i == RETAINED) { s_retention_enabled = 1; s_retention_limit = n; }
            } else if (i != DENY) {
                /* Native frames include process-wide state and arbitrary bytes.
                 * Never promise portable request or field isolation here. */
                fprintf(stderr, "slime: unsupported native recording policy key %s\n", keys[i]);
                return 0;
            } else {
                p = policy_deny_list(p);
                if (!p) return 0;
            }
        }
        p = policy_space(p, 0);
        if (*p != '\n' && *p != '\0') return 0;
    }
    rebuild_deny_matcher();
    return 1;
}

static void parse_policy_file(const char *path) {
    enum { POLICY_LIMIT = 65536 };
    FILE *fp = fopen(path, "rb");
    char *buf = fp ? (char *)malloc(POLICY_LIMIT + 1u) : NULL;
    size_t size = buf ? fread(buf, 1, POLICY_LIMIT + 1u, fp) : 0;
    int valid = buf && !ferror(fp) && feof(fp) && size <= POLICY_LIMIT && !memchr(buf, 0, size);
    if (fp && fclose(fp)) valid = 0;
    if (valid) {
        buf[size] = '\0';
        valid = parse_policy(buf);
    }
    free(buf);
    if (!valid) {
        s_rec_mode = 0;
        fputs("slime: recording disabled, invalid or unreadable recording policy\n", stderr);
    }
}

static int denies_field(const char *field) {
    for (size_t i = 0; i < s_extra_deny_len; i++) {
        if (strcmp(field, s_extra_deny[i]) == 0) return 1;
    }
    return 0;
}

static int matches_deny_rule_fallback(const char *text, size_t len) {
    char local[256];
    char *low = len < sizeof(local) ? local : (char *)malloc(len + 1u);
    if (!low) return 1;
    for (size_t i = 0; i < len; i++)
        low[i] = text[i] ? (char)tolower((unsigned char)text[i]) : ' ';
    low[len] = '\0';
    int hit = 0;
    for (size_t j = 0; k_mandatory_deny[j]; j++) {
        if (strstr(low, k_mandatory_deny[j])) { hit = 1; break; }
    }
    if (!hit) {
        for (size_t j = 0; j < s_extra_deny_len; j++) {
            if (s_extra_deny[j] && strstr(low, s_extra_deny[j])) { hit = 1; break; }
        }
    }
    if (low != local) free(low);
    return hit;
}

static int matches_deny_rule(const char *text, size_t len) {
    if (!text || len == 0u) return 0;
    pthread_once(&s_deny_once, init_deny_matcher_once);
    const deny_matcher_t *m = &s_deny_matcher;
    if (m->fallback) return matches_deny_rule_fallback(text, len);
    for (size_t i = 0; i < len; i++) {
        unsigned char c = s_lower_lut[(unsigned char)text[i]];
        if (!((m->first_bits[c >> 6] >> (c & 63u)) & 1u)) continue;
        for (uint16_t idx = m->head[c]; idx; idx = m->rules[idx - 1u].next) {
            const deny_rule_t *r = &m->rules[idx - 1u];
            if (r->len > len - i) continue;
            size_t k = 1u;
            while (k < r->len && s_lower_lut[(unsigned char)text[i + k]] == (unsigned char)r->word[k]) k++;
            if (k == r->len) return 1;
        }
    }
    return 0;
}

static int denied_label_cache(rec_label_t *cache, const char *text, size_t len) {
    if (!len) return 0;
    if (len > sizeof(cache[0].text)) return matches_deny_rule(text, len);
    const size_t count = 64u;
    size_t index = fnv1a64((const uint8_t *)text, len) % count;
    rec_label_t *entry = &cache[index];
    /* Common HTTP and SQL labels collide. Bound probing, then evict the
     * home slot if necessary, only after checking the current policy. */
    for (size_t j = 0; j < 8; j++) {
        rec_label_t *slot = &cache[(index + j) % count];
        if (slot->len == len && !memcmp(slot->text, text, len)) return 0;
        if (!slot->len) { entry = slot; break; }
    }
    if (matches_deny_rule(text, len)) return 1;
    memcpy(entry->text, text, len);
    entry->len = len;
    return 0;
}

static int denied_label_locked(const char *text, size_t len) {
    return denied_label_cache(s_public_labels, text, len);
}

static _Thread_local rec_label_t s_tls_labels[64];
static _Thread_local uint64_t s_tls_policy_gen;

static int tls_denied_label(const char *text, size_t len) {
    uint64_t gen = atomic_load_explicit(&s_policy_gen, memory_order_acquire);
    if (s_tls_policy_gen != gen) {
        memset(s_tls_labels, 0, sizeof(s_tls_labels));
        s_tls_policy_gen = gen;
    }
    return denied_label_cache(s_tls_labels, text, len);
}

static void record_redacted_field_locked(const char *name, size_t len) {
    if (!name || len == 0u) return;
    add_unique_str(&s_redacted_fields, &s_redacted_len, &s_redacted_cap, name, len);
}

typedef struct {
    char inline_names[8][64];
    size_t inline_lens[8];
    size_t count;
    char **extra;
    size_t *extra_lens;
    size_t extra_len, extra_cap;
    int incomplete;
    int ambiguous_id;
    int force_reason;
    char reason[128];
} rec_notes_t;

static void notes_redact(rec_notes_t *notes, const char *name, size_t len) {
    if (!notes || !name || !len) return;
    if (notes->count < 8u && len < sizeof(notes->inline_names[0])) {
        memcpy(notes->inline_names[notes->count], name, len);
        notes->inline_names[notes->count][len] = '\0';
        notes->inline_lens[notes->count] = len;
        notes->count++;
        return;
    }
    if (notes->extra_len == notes->extra_cap) {
        size_t ncap = notes->extra_cap ? (notes->extra_cap * 2u) : 8u;
        char **nn = (char **)realloc(notes->extra, ncap * sizeof(char *));
        size_t *nl = (size_t *)realloc(notes->extra_lens, ncap * sizeof(size_t));
        if (!nn || !nl) {
            if (nn) notes->extra = nn;
            if (nl) notes->extra_lens = nl;
            return;
        }
        notes->extra = nn;
        notes->extra_lens = nl;
        notes->extra_cap = ncap;
    }
    char *copy = (char *)malloc(len + 1u);
    if (!copy) return;
    memcpy(copy, name, len);
    copy[len] = '\0';
    notes->extra[notes->extra_len] = copy;
    notes->extra_lens[notes->extra_len] = len;
    notes->extra_len++;
}

static void notes_free(rec_notes_t *notes) {
    for (size_t i = 0; i < notes->extra_len; i++) free(notes->extra[i]);
    free(notes->extra);
    free(notes->extra_lens);
    notes->extra = NULL;
    notes->extra_lens = NULL;
    notes->extra_len = notes->extra_cap = 0u;
}

static void notes_commit_locked(rec_notes_t *notes) {
    for (size_t i = 0; i < notes->count; i++)
        record_redacted_field_locked(notes->inline_names[i], notes->inline_lens[i]);
    for (size_t i = 0; i < notes->extra_len; i++)
        record_redacted_field_locked(notes->extra[i], notes->extra_lens[i]);
    if (notes->incomplete) {
        if (s_rec_complete || notes->force_reason)
            snprintf(s_incomplete_reason, sizeof(s_incomplete_reason), "%s", notes->reason);
        s_rec_complete = 0;
    }
    notes_free(notes);
}

static void json_string_content(json_buf *fp, const char *s, size_t len) {
    static const uint8_t needs_esc[256] = {
        1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1, 1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,
        0,0,1,0,0,0,0,0,0,0,0,0,0,0,0,0, 0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
        0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0, 0,0,0,0,0,0,0,0,0,0,0,0,1,0,0,0,
    };
    size_t start = 0;
    for (size_t i = 0; i < len; i++) {
        unsigned char c = (unsigned char)s[i];
        if (!needs_esc[c]) continue;
        if (i > start) json_bytes(fp, s + start, i - start);
        if (c == '"' || c == '\\') { json_char(fp, '\\'); json_char(fp, (int)c); }
        else if (c == '\n') json_text(fp, "\\n");
        else if (c == '\r') json_text(fp, "\\r");
        else if (c == '\t') json_text(fp, "\\t");
        else json_format(fp, "\\u%04x", (unsigned)c);
        start = i + 1;
    }
    if (len > start) json_bytes(fp, s + start, len - start);
}

static void json_escape_append(json_buf *fp, const char *s, size_t len) {
    json_char(fp, '"');
    json_string_content(fp, s, len);
    json_char(fp, '"');
}

#ifdef SLIME_CAP_DB_ACTIVE
/* SQLite still supplies a fresh snapshot on every event. Reuse only the
 * already-encoded row prefix whose complete binary column names, types and
 * values match this snapshot. Table metadata is always encoded afresh.
 * The hash only chooses a slot. Never accept a hash as proof of equality.
 * At most four 128 KiB entries, only when no redaction was required. */
typedef struct {
    uint8_t *bytes;
    size_t raw, encoded, raw_cap, encoded_cap;
    uint32_t rows, columns;
} row_prefix;

static row_prefix s_prefixes[4];
static pthread_mutex_t s_prefix_mu = PTHREAD_MUTEX_INITIALIZER;

static void clear_prefixes_locked(void) {
    pthread_mutex_lock(&s_prefix_mu);
    for (size_t i = 0; i < 4; ++i) free(s_prefixes[i].bytes);
    memset(s_prefixes, 0, sizeof(s_prefixes));
    pthread_mutex_unlock(&s_prefix_mu);
}

static void save_prefix_locked(row_prefix *entry, const uint8_t *data, size_t raw,
                               const json_buf *mem, size_t start, uint32_t rows, uint32_t columns,
                               int append) {
    if (mem->failed || rows < 8u || !columns || s_frame_full) return;
    size_t encoded = mem->len - start;
    size_t cap = s_frame_budget / 4;
    if (cap > 128 * 1024) cap = 128 * 1024;
    if (raw > cap || encoded > cap - raw || !encoded) return;
    /* Append only the new suffix of an exactly matched prefix. Reserve
     * separate space for raw and JSON bytes in the same allocation, so a
     * new row need not move all previous rows. Growth stays under cap. */
    size_t old_raw = append ? entry->raw : 0;
    size_t old_encoded = append ? entry->encoded : 0;
    if (raw > entry->raw_cap || encoded > entry->encoded_cap) {
        size_t raw_cap = raw * 2;
        if (raw_cap > cap - encoded) raw_cap = cap - encoded;
        size_t encoded_cap = encoded * 2;
        if (encoded_cap > cap - raw_cap) encoded_cap = cap - raw_cap;
        uint8_t *bytes = realloc(entry->bytes, raw_cap + encoded_cap);
        if (!bytes) return;
        /* A different table may previously have occupied this slot and
         * left spare capacity biased toward either representation. */
        old_raw = old_encoded = 0;
        entry->bytes = bytes;
        entry->raw_cap = raw_cap;
        entry->encoded_cap = encoded_cap;
    }
    memcpy(entry->bytes + old_raw, data + old_raw, raw - old_raw);
    memcpy(entry->bytes + entry->raw_cap + old_encoded,
           mem->data + start + old_encoded, encoded - old_encoded);
    entry->raw = raw;
    entry->encoded = encoded;
    entry->rows = rows;
    entry->columns = columns;
}

static void write_single_slmp_table(
    json_buf *mem, const uint8_t *p, size_t len, rec_notes_t *notes) {
    if (!p || len < 30u || memcmp(p, "SLMP", 4) != 0) {
        mem->failed = JSON_BAD_SNAPSHOT;
        return;
    }
    size_t pos = 4u;
    uint32_t ver = rd_u32_le(p + pos); pos += 4u;
    uint64_t connection = 0;
    uint8_t mode = 0;
    if (ver == 2) {
        if (len < 39u) { mem->failed = JSON_BAD_SNAPSHOT; return; }
        connection = rd_u64_le(p + pos); pos += 8;
        mode = p[pos++];
        if (!connection || mode > 2) { mem->failed = JSON_BAD_SNAPSHOT; return; }
    }
    uint64_t schema_v = rd_u64_le(p + pos); pos += 8u;
    uint64_t user_v = rd_u64_le(p + pos); pos += 8u;
    if ((ver != 1u && ver != 2u) || pos + 2u > len) { mem->failed = JSON_BAD_SNAPSHOT; return; }
    uint16_t tlen = rd_u16_le(p + pos); pos += 2u;
    if (pos + tlen + 4u > len) { mem->failed = JSON_BAD_SNAPSHOT; return; }
    const char *tname = (const char *)(p + pos); pos += tlen;
    uint32_t ddl_len = rd_u32_le(p + pos); pos += 4u;
    if (pos + ddl_len + 8u > len) { mem->failed = JSON_BAD_SNAPSHOT; return; }
    const char *ddl = (const char *)(p + pos);
    pos += ddl_len;
    uint32_t col_count = rd_u32_le(p + pos); pos += 4u;
    uint32_t row_count = rd_u32_le(p + pos); pos += 4u;

    size_t columns_start = pos;
    /* Most tables fit on the stack. Wide tables use one allocation,
     * and a truncated column list can never become a complete prestate. */
    typedef struct { const char *name; size_t len; int redacted; } column_t;
    column_t local[16];
    if (!col_count || col_count > (len - pos) / 2u) {
        mem->failed = JSON_BAD_SNAPSHOT;
        return;
    }
    column_t *cols = col_count <= 16 ? local : malloc(col_count * sizeof(*cols));
    if (!cols) {
        mem->failed = JSON_OOM;
        return;
    }
    uint32_t pk_col_idx = 0u;
    int has_id_col = 0;
    uint32_t parsed_cols = 0u;
    bool private_id = false;
    json_text(mem, "{\"table\":");
    json_escape_append(mem, tname, tlen);
    if (ver == 2) {
        json_text(mem, ",\"delta_version\":1,\"connection\":");
        json_uint(mem, connection);
        json_text(mem, ",\"snapshot\":");
        json_text(mem, mode == 0 ? "\"base\"" : mode == 1 ? "\"ref\"" : "\"changes\"");
    }
    if (ddl_len > 0u) {
        json_text(mem, ",\"ddl\":");
        json_escape_append(mem, ddl, ddl_len);
    }
    json_text(mem, ",\"schema_version\":");
    json_uint(mem, schema_v);
    json_text(mem, ",\"user_version\":");
    json_uint(mem, user_v);
    json_text(mem, ",\"columns\":[");
    for (uint32_t c = 0; c < col_count; c++) {
        if (pos + 2u > len) break;
        uint16_t cl = rd_u16_le(p + pos); pos += 2u;
        if (pos + cl > len) break;
        cols[c].name = (const char *)(p + pos);
        cols[c].len = cl;
        cols[c].redacted = notes ? tls_denied_label(cols[c].name, cl) : denied_label_locked(cols[c].name, cl);
        /* An INTEGER PRIMARY KEY can alias rowid, regardless of its name.
         * Never expose the physical key when a column is private. */
        if (cols[c].redacted) private_id = true;
        if (!has_id_col && ((cl == 2u && memcmp(cols[c].name, "id", 2) == 0)
            || (cl == 9u && memcmp(cols[c].name, "singleton", 9) == 0))) {
            pk_col_idx = c;
            has_id_col = 1;
        }
        if (c > 0u) json_char(mem, ',');
        json_escape_append(mem, cols[c].name, cl);
        pos += cl;
        parsed_cols++;
    }
    if (parsed_cols != col_count) {
        mem->failed = JSON_BAD_SNAPSHOT;
        if (cols != local) free(cols);
        return;
    }
    json_text(mem, "],\"pk_column\":");
    json_escape_append(mem, cols[pk_col_idx].name, cols[pk_col_idx].len);
    json_text(mem, mode ? ",\"delta\":[" : ",\"rows\":[");
    row_prefix *entry = NULL;
    size_t start = mem->len;
    uint32_t reused = 0;
    int cacheable = ver == 1 && !recording_full();
    if (cacheable) {
        pthread_mutex_lock(&s_prefix_mu);
        entry = &s_prefixes[fnv1a64((const uint8_t *)tname, tlen) % 4u];
        if (entry->bytes && entry->columns == col_count && entry->rows <= row_count
            && entry->raw <= len - columns_start
            && !memcmp(entry->bytes, p + columns_start, entry->raw)) {
            json_bytes(mem, (const char *)entry->bytes + entry->raw_cap, entry->encoded);
            pos = columns_start + entry->raw;
            reused = entry->rows;
        }
    }
    for (uint32_t r = reused; r < row_count; r++) {
        if (r > 0u) json_char(mem, ',');
        json_char(mem, '{');
        int64_t rowid = 0;
        if (ver == 2) {
            if (len - pos < 9 || mode == 1) goto invalid;
            uint8_t op = p[pos++];
            if (mode == 0 ? op != 0 : (op != 1 && op != 2)) goto invalid;
            if (op) json_text(mem, op == 1 ? "\"op\":\"remove\"," : "\"op\":\"put\",");
            if (private_id) goto invalid;
            json_text(mem, "\"rowid\":");
            rowid = (int64_t)rd_u64_le(p + pos);
            json_int(mem, rowid);
            json_char(mem, ',');
            pos += 8;
        }
        size_t r_pos = pos;
        char pk_buf[64];
        const char *pk_ptr = NULL;
        size_t pk_len = 0u;
        int pk_redacted = 0;
        for (uint32_t c = 0; c <= pk_col_idx; c++) {
            if (r_pos >= len) break;
            uint8_t tag = p[r_pos++];
            int is_pk = (c == pk_col_idx);
            if (tag == 0u) {
                if (is_pk) { pk_ptr = "null"; pk_len = 4u; }
            } else if (tag == 1u && r_pos + 8u <= len) {
                int64_t iv = (int64_t)rd_u64_le(p + r_pos); r_pos += 8u;
                if (is_pk) {
                    if (cols[c].redacted) pk_redacted = 1;
                    else { int n = snprintf(pk_buf, sizeof(pk_buf), "%lld", (long long)iv); pk_ptr = pk_buf; pk_len = (n > 0) ? (size_t)n : 0u; }
                }
            } else if (tag == 2u && r_pos + 8u <= len) {
                uint64_t bits = rd_u64_le(p + r_pos); r_pos += 8u;
                if (is_pk) {
                    if (cols[c].redacted) pk_redacted = 1;
                    else { int n = snprintf(pk_buf, sizeof(pk_buf), "%llu", (unsigned long long)bits); pk_ptr = pk_buf; pk_len = (n > 0) ? (size_t)n : 0u; }
                }
            } else if ((tag == 3u || tag == 4u) && r_pos + 4u <= len) {
                uint32_t vlen = rd_u32_le(p + r_pos); r_pos += 4u;
                if (r_pos + vlen > len) break;
                if (is_pk) {
                    if (cols[c].redacted || matches_deny_rule((const char *)(p + r_pos), vlen)) pk_redacted = 1;
                    else if (tag == 3u) { pk_ptr = (const char *)(p + r_pos); pk_len = vlen; }
                }
                r_pos += vlen;
            }
        }
        if (pk_redacted) {
            cacheable = 0;
            pk_ptr = "<REDACTED>";
            pk_len = 10u;
        } else if (!pk_ptr) {
            /* BLOB display keys have no textual label. A change's position
             * is unrelated to the row's position in a baseline. Only the
             * legacy full-snapshot format uses a frame-local ordinal. */
            int n = ver == 2 ? snprintf(pk_buf, sizeof(pk_buf), "%lld", (long long)rowid)
                             : snprintf(pk_buf, sizeof(pk_buf), "%u", (unsigned)r);
            pk_ptr = pk_buf;
            pk_len = (n > 0) ? (size_t)n : 0u;
        }
        json_text(mem, "\"pk\":");
        json_escape_append(mem, pk_ptr, pk_len);
        json_text(mem, ",\"version\":1,\"cols\":{");
        for (uint32_t c = 0; c < col_count; c++) {
            if (pos >= len) goto invalid;
            uint8_t tag = p[pos++];
            if (c > 0u) json_char(mem, ',');
            json_escape_append(mem, cols[c].name, cols[c].len);
            json_char(mem, ':');
            if (tag == 0u) {
                json_text(mem, "{\"t\":\"null\"}");
            } else if (tag == 1u && pos + 8u <= len) {
                int64_t iv = (int64_t)rd_u64_le(p + pos); pos += 8u;
                if (cols[c].redacted) {
                    cacheable = 0;
                    if (notes) notes_redact(notes, cols[c].name, cols[c].len);
                    else record_redacted_field_locked(cols[c].name, cols[c].len);
                    json_text(mem, "{\"t\":\"text\",\"v\":\"<REDACTED>\"}");
                } else {
                    json_text(mem, "{\"t\":\"i64\",\"v\":");
                    json_int(mem, iv);
                    json_char(mem, '}');
                }
            } else if (tag == 2u && pos + 8u <= len) {
                uint64_t bits = rd_u64_le(p + pos); pos += 8u;
                if (cols[c].redacted) {
                    cacheable = 0;
                    if (notes) notes_redact(notes, cols[c].name, cols[c].len);
                    else record_redacted_field_locked(cols[c].name, cols[c].len);
                    json_text(mem, "{\"t\":\"text\",\"v\":\"<REDACTED>\"}");
                } else {
                    json_text(mem, "{\"t\":\"f64\",\"v\":");
                    json_uint(mem, bits);
                    json_char(mem, '}');
                }
            } else if ((tag == 3u || tag == 4u) && pos + 4u <= len) {
                uint32_t vlen = rd_u32_le(p + pos); pos += 4u;
                if (vlen > len - pos) goto invalid;
                const char *vp = (const char *)(p + pos);
                pos += vlen;
                if (cols[c].redacted || matches_deny_rule(vp, vlen)) {
                    cacheable = 0;
                    const char *rn = cols[c].redacted ? cols[c].name : "value";
                    size_t rl = cols[c].redacted ? cols[c].len : 5u;
                    if (notes) notes_redact(notes, rn, rl);
                    else record_redacted_field_locked(rn, rl);
                    json_text(mem, "{\"t\":\"text\",\"v\":\"<REDACTED>\"}");
                } else if (tag == 3u) {
                    json_text(mem, "{\"t\":\"text\",\"v\":");
                    json_escape_append(mem, vp, vlen);
                    json_char(mem, '}');
                } else {
                    json_text(mem, "{\"t\":\"blob\",\"v\":\"");
                    size_t vlen_sz = (size_t)vlen;
                    if (vlen_sz <= (SIZE_MAX - 2u) / 2u) {
                        size_t need = vlen_sz * 2u + 2u;
                        if (json_reserve(mem, need)) {
                            static const char hex[] = "0123456789abcdef";
                            char *dst = mem->data + mem->len;
                            for (uint32_t b = 0; b < vlen; b++) {
                                unsigned byte = (unsigned char)vp[b];
                                dst[b * 2u] = hex[byte >> 4];
                                dst[b * 2u + 1u] = hex[byte & 15u];
                            }
                            dst[vlen_sz * 2u] = '"';
                            dst[vlen_sz * 2u + 1u] = '}';
                            mem->len += need;
                        }
                    } else {
                        mem->failed = JSON_OOM;
                    }
                }
            } else {
                goto invalid;
            }
        }
        json_text(mem, "}}");
    }
    if (pos != len) goto invalid;
    if (entry) {
        if (cacheable && reused < row_count)
            save_prefix_locked(entry, p + columns_start, len - columns_start,
                               mem, start, row_count, col_count, reused != 0);
        pthread_mutex_unlock(&s_prefix_mu);
    }
    json_text(mem, "]}");
    if (cols != local) free(cols);
    return;
invalid:
    if (entry) pthread_mutex_unlock(&s_prefix_mu);
    mem->failed = JSON_BAD_SNAPSHOT;
    if (cols != local) free(cols);
}

static void write_prestate_payload_json(
    json_buf *mem, const uint8_t *p, size_t len, const char *fallback_table, rec_notes_t *notes) {
    (void)fallback_table;
    json_text(mem, "\"tables\":[");
    write_single_slmp_table(mem, p, len, notes);
    json_char(mem, ']');
}

static void write_slmb_tables_json(json_buf *mem, const uint8_t *p, size_t len, rec_notes_t *notes) {
    if (!p || len < 8u || memcmp(p, "SLMB", 4) != 0) { mem->failed = JSON_BAD_SNAPSHOT; return; }
    uint32_t count = rd_u32_le(p + 4u);
    size_t pos = 8u;
    json_text(mem, ",\"tables\":[");
    uint32_t emitted = 0u;
    for (uint32_t i = 0u; i < count && pos + 4u <= len; i++) {
        uint32_t tlen = rd_u32_le(p + pos);
        pos += 4u;
        if (pos + tlen > len) break;
        if (emitted > 0u) json_char(mem, ',');
        write_single_slmp_table(mem, p + pos, tlen, notes);
        emitted++;
        pos += tlen;
    }
    if (emitted != count || pos != len) mem->failed = JSON_BAD_SNAPSHOT;
    json_char(mem, ']');
}
#endif

static void push_frame_locked(uint16_t kind, const json_buf *frame) {
    size_t len = frame->len;
    /* Match the portable recorder: payload plus the 22-byte frame header.
     * Once over budget, retain only the contiguous prefix of the history. */
    size_t frame_bytes = len + 22u;
    if (!s_frame_full) {
        const char *reason = NULL;
        if (s_frames_len >= s_event_budget) reason = "ring_overflow";
        else if (frame_bytes > s_frame_budget - s_rec_bytes) reason = "byte_limit_exceeded";
        if (reason) {
            atomic_store_explicit(&s_frame_full, 1, memory_order_release);
            atomic_store_explicit(&slime_record_events_active, 0, memory_order_release);
            atomic_store_explicit(&slime_record_heap_active, 0, memory_order_release);
            s_rec_complete = 0;
            strcpy(s_incomplete_reason, reason);
            int ring = s_frames_len >= s_event_budget;
            if (!ring && s_frame_budget == SLIME_REC_POLICY_MAX_BYTES)
                fprintf(stderr, "slime: recording incomplete, byte limit reached (%zu). "
                        "max_bytes is at its maximum. Start a new recording.\n", s_frame_budget);
            else fprintf(stderr, "slime: recording incomplete, %s limit reached (%zu). "
                    "Raise [limits] %s in --record-policy or SLIME_RECORD_POLICY.\n",
                    ring ? "event" : "byte", ring ? s_event_budget : s_frame_budget,
                    ring ? "max_ring_events" : "max_bytes");
        }
    }
    if (s_frame_full) {
        atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
        atomic_fetch_add_explicit(&s_rec_dropped_bytes, (uint64_t)frame_bytes, memory_order_relaxed);
        if (!frame->borrowed) free(frame->data);
        return;
    }
    if (s_frames_len == s_frames_cap) {
        size_t ncap = s_frames_cap ? (s_frames_cap * 2u) : 64u;
        if (ncap > s_event_budget) ncap = s_event_budget;
        rec_frame_t *nf = (rec_frame_t *)realloc(s_frames, ncap * sizeof(rec_frame_t));
        if (!nf) {
            atomic_store_explicit(&s_frame_full, 1, memory_order_release);
            atomic_store_explicit(&slime_record_events_active, 0, memory_order_release);
            atomic_store_explicit(&slime_record_heap_active, 0, memory_order_release);
            s_rec_complete = 0;
            atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
            atomic_fetch_add_explicit(&s_rec_dropped_bytes, (uint64_t)frame_bytes, memory_order_relaxed);
            fputs("slime: recording incomplete, recorder allocation failed\n", stderr);
            strncpy(s_incomplete_reason, "recorder_oom", sizeof(s_incomplete_reason) - 1u);
            if (!frame->borrowed) free(frame->data);
            return;
        }
        s_frames = nf;
        s_frames_cap = ncap;
    }
    s_frames[s_frames_len].seq = s_rec_seq++;
    s_frames[s_frames_len].kind = kind;
    s_frames[s_frames_len].json = frame->data;
    s_frames[s_frames_len].borrowed = frame->borrowed;
    /* Include the terminator in the reservation, never in the wire size.
     * Commit the borrowed range only once the frame is accepted. */
    size_t spare = frame->cap - len - 1u;
    if (frame->borrowed || spare > s_tail.cap)
        s_tail = (json_buf){.data = frame->data + len + 1u, .cap = spare, .borrowed = 1};
    s_frames[s_frames_len].len = len;
    s_frames_len++;
    s_rec_bytes += frame_bytes;
}

/* Count and publish under one directory lock shared by native writers.
 * Never evict existing evidence. No state file or cleanup job is needed. */
static int archive_name(const char *name) {
    const size_t suffix = sizeof(".slimerun") - 1u;
    size_t len = strlen(name);
    return len >= suffix && strcasecmp(name + len - suffix, ".slimerun") == 0;
}

static int publish_archive(const char *temp) {
    if (!s_retention_enabled) return rename(temp, s_out_path) == 0;
    if (!s_retention_limit || !archive_name(s_out_path)) return 0;

    char parent[sizeof(s_out_path)];
    strcpy(parent, s_out_path);
    char *slash = strrchr(parent, '/');
    if (slash) slash[1] = '\0';
    DIR *dir = opendir(slash ? parent : ".");
    if (!dir) return 0;
    int fd = dirfd(dir);
    int ok = 0;
    /* Avoid an unbounded wait at server shutdown, even on a busy directory. */
    for (int attempt = 0; attempt < 100; attempt++) {
        if (flock(fd, LOCK_EX | LOCK_NB) == 0) {
            size_t count = 0;
            struct dirent *entry;
            errno = 0;
            while ((entry = readdir(dir)) != NULL) {
                if (archive_name(entry->d_name) && ++count >= s_retention_limit) break;
                errno = 0;
            }
            /* A hard link publishes only if the requested name is fresh. */
            if (!entry && !errno && link(temp, s_out_path) == 0) {
                ok = 1;
                if (unlink(temp)) fputs("slime: recording temporary file remains\n", stderr);
            }
            break;
        }
        if (errno != EWOULDBLOCK && errno != EINTR) break;
        struct timespec delay = {0, 1000000};
        nanosleep(&delay, NULL);
    }
    closedir(dir);
    return ok;
}

static void flush_archive_locked(void) {
    if (s_rec_flushed || !s_rec_enabled) return;
    s_rec_flushed = 1;
    if (s_rec_mode == 1 && !s_rec_failed) return;

    /* A process may flush before the connection close callback. */
    for (size_t i = 0; i < SLIME_REC_MAX_CONNS; ++i) {
        const rec_conn_t *c = &s_conns[i];
        if (c->overlapping_tail || (c->pipelined && c->active)) {
            if (s_rec_complete) strcpy(s_incomplete_reason, "incomplete_http_pipeline");
            s_rec_complete = 0;
        }
    }

    /* A short write at a frame boundary could otherwise look complete. */
    struct stat st;
    if (lstat(s_out_path, &st) == 0 && !S_ISREG(st.st_mode)) {
        fputs("slime: recording output must be a regular file\n", stderr);
        return;
    }

    json_buf header = {0}, *hmem = &header;
    const char *mode_s = (s_rec_mode == 2) ? "all" : "failed";
    json_format(hmem,
        "{\"abi_version\":\"0.0.7-v1\",\"build_options\":\"record\",\"capability_grants\":[],"
        "\"complete\":%s,\"compiler_version\":\"" SLIME_COMPILER_VERSION "\","
        "\"dropped_bytes\":%llu,\"dropped_events\":%llu,"
        "\"excluded_requests\":0,\"fidelity\":\"exact\",\"format_version\":2,"
        "\"handle_abi\":\"u64((generation_u32 << 32) | slot_u32)\",\"handler_fn\":\"main\","
        "\"incomplete_reason\":",
        s_rec_complete ? "true" : "false",
        (unsigned long long)atomic_load_explicit(&s_rec_dropped_bytes, memory_order_relaxed),
        (unsigned long long)atomic_load_explicit(&s_rec_dropped_events, memory_order_relaxed));
    if (!s_rec_complete && s_incomplete_reason[0] != '\0') {
        json_escape_append(hmem, s_incomplete_reason, strlen(s_incomplete_reason));
    } else {
        json_text(hmem, "null");
    }
    json_format(hmem,
        ",\"package_sha256\":\"\",\"policy\":{\"mode\":\"%s\"},"
        "\"provider_id\":\"native_sqlite_v1\",\"readonly_digests\":{},\"redacted_fields\":[",
        mode_s);
    for (size_t i = 0; i < s_redacted_len; i++) {
        if (i > 0u) json_char(hmem, ',');
        json_escape_append(hmem, s_redacted_fields[i], strlen(s_redacted_fields[i]));
    }
    json_text(hmem, "],\"schema_id\":\"");
    json_text(hmem, s_saw_http ? "native_http_sql_v1" : "native_v1");
    json_text(hmem, "\",\"schema_version\":1,\"seed\":0,\"source_sha256\":\"\"}");
    char *hdr = json_finish(hmem);
    size_t hlen = hmem->len;
    if (!hdr || hlen > UINT32_MAX) { free(hdr); return; }

    char temp[sizeof(s_out_path) + sizeof(".tmp.XXXXXX")];
    snprintf(temp, sizeof(temp), "%s.tmp.XXXXXX", s_out_path);
    int fd = mkstemp(temp);
    FILE *fp = fd < 0 ? NULL : fdopen(fd, "wb");
    if (!fp) {
        if (fd >= 0) { close(fd); unlink(temp); }
        free(hdr);
        fputs("slime: cannot create recording\n", stderr);
        return;
    }

    int io_ok = 1;
    uint8_t prefix[20];
    memcpy(prefix, "SLMRUN02", 8);
    put_u32_le(prefix + 8, (uint32_t)hlen);
    put_u64_le(prefix + 12, fnv1a64((const uint8_t *)hdr, hlen));
    if (fwrite(prefix, 1, sizeof(prefix), fp) != sizeof(prefix) || fwrite(hdr, 1, hlen, fp) != hlen) {
        io_ok = 0;
    }
    free(hdr);

    for (size_t i = 0; i < s_frames_len && io_ok; i++) {
        rec_frame_t *fr = &s_frames[i];
        uint8_t fhdr[22];
        put_u32_le(fhdr, (uint32_t)fr->len);
        put_u64_le(fhdr + 4, fr->seq);
        put_u16_le(fhdr + 12, fr->kind);
        /* The checksum covers little-endian sequence and kind followed by
         * the payload. Stream both spans directly from their wire buffers. */
        uint64_t csum = fnv1a64(fhdr + 4, 10);
        csum = fnv1a64_update(csum, (const uint8_t *)fr->json, fr->len);
        put_u64_le(fhdr + 14, csum);
        if (fwrite(fhdr, 1, sizeof(fhdr), fp) != sizeof(fhdr)
            || fwrite(fr->json, 1, fr->len, fp) != fr->len) {
            io_ok = 0;
        }
    }
    if (fflush(fp) != 0) io_ok = 0;
    if (fclose(fp) != 0) io_ok = 0;
    if (!io_ok || !publish_archive(temp)) {
        unlink(temp);
        fputs(!s_retention_enabled ? "slime: cannot publish recording\n"
            : "slime: cannot retain recording, check max_retained and fresh .slimerun path\n", stderr);
    }
}

static void enc_net_accept(uint64_t handle, uint64_t ns);
static void enc_net_read(uint64_t handle, const uint8_t *buf, size_t n, uint64_t ns);
static void enc_net_write(uint64_t handle, const uint8_t *buf, size_t n, uint64_t ns);
static void enc_net_close(uint64_t handle, uint64_t ns);
#ifdef SLIME_CAP_DB_ACTIVE
static void enc_store_event(const rec_ev_hdr_t *h, const rec_store_meta_t *meta,
                            const uint8_t *payload, const char *detail);
static void enc_attach_db(uint64_t conn, int ok, uint64_t ns);
#endif

static void rec_push_slab_locked(rec_slab_t *s) {
    s->next = NULL;
    if (s_q_tail) s_q_tail->next = s;
    else s_q_head = s;
    s_q_tail = s;
    s_q_queued_bytes += s->used;
    if (s_q_queued_bytes >= s_q_watermark_bytes || s_q_flush_done < s_q_flush_req || s_q_stop) {
        if (!s_q_woken) {
            s_q_woken = 1;
            pthread_cond_signal(&s_q_not_empty);
        }
    }
}

static rec_slab_t *rec_ensure_cur_locked(size_t need) {
    for (;;) {
        if (!s_q_active) return NULL;
        if (s_q_cur) {
            if (s_q_cur->cap - s_q_cur->used >= need) return s_q_cur;
            if (s_q_cur->used > 0u) rec_push_slab_locked(s_q_cur);
            else {
                s_q_cur->next = s_q_free;
                s_q_free = s_q_cur;
            }
            s_q_cur = NULL;
        }
        if (s_q_free && s_q_free->cap >= need) {
            s_q_cur = s_q_free;
            s_q_free = s_q_cur->next;
            s_q_cur->next = NULL;
            s_q_cur->used = 0u;
            continue;
        }
        if (s_q_alloc_slabs < s_q_max_slabs) {
            size_t cap = need > REC_SLAB_BYTES ? need : REC_SLAB_BYTES;
            rec_slab_t *s = (rec_slab_t *)malloc(sizeof(rec_slab_t) + cap);
            if (s) {
                s->next = NULL;
                s->used = 0u;
                s->cap = cap;
                s->oversized = 0;
                s_q_alloc_slabs++;
                s_q_cur = s;
                continue;
            }
            if (s_q_alloc_slabs == 0u) {
                atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
                atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
                return NULL;
            }
        }
        if (!s_q_woken) {
            s_q_woken = 1;
            pthread_cond_signal(&s_q_not_empty);
        }
        pthread_cond_wait(&s_q_not_full, &s_q_mu);
    }
}

static void rec_write_ev_bytes(
    uint8_t *dst, uint8_t op, uint8_t flags, uint16_t event_kind,
    uint64_t handle, uint64_t ns,
    const rec_store_meta_t *meta, const void *p1, size_t len1, const void *p2, size_t len2) {
    rec_ev_hdr_t h = {
        .op = op, .flags = flags, .event_kind = event_kind,
        .len1 = (uint32_t)len1, .len2 = (uint32_t)len2, .pad = 0u,
        .handle = handle, .ns = ns,
    };
    memcpy(dst, &h, sizeof(h));
    size_t off = sizeof(h);
    if (meta) {
        memcpy(dst + off, meta, sizeof(*meta));
        off += sizeof(*meta);
    }
    if (len1 && p1) {
        memcpy(dst + off, p1, len1);
        off += len1;
    }
    if (len2 && p2) {
        memcpy(dst + off, p2, len2);
    }
}

/* Flush any staged TLS raw events, pending TLS heap batch, and deferred frees
 * into the global FIFO queue in exact causal order. Caller holds s_q_mu and
 * must free out_free[0..*out_free_n-1] strictly after unlocking s_q_mu. */
static void rec_flush_tls_locked(rec_tls_t *t, void **out_free, uint32_t *out_free_n) {
    *out_free_n = 0u;
    if (!rec_tls_has_any(t)) return;
#ifdef SLIME_RECORD_HEAP
    uint32_t fn = t->free_n;
    if (fn != 0u) {
        memcpy(out_free, t->free_q, (size_t)fn * sizeof(void *));
        t->free_n = 0u;
        *out_free_n = fn;
    }
#else
    (void)out_free;
#endif
    if (!s_q_active || t->epoch != atomic_load_explicit(&s_q_epoch, memory_order_relaxed)) {
        t->raw_used = 0u;
        rec_tls_reset_heap(t);
        return;
    }
    if (t->raw_used != 0u) {
        rec_slab_t *cur = rec_ensure_cur_locked(t->raw_used);
        if (cur) {
            memcpy(cur->data + cur->used, t->raw, t->raw_used);
            cur->used += t->raw_used;
        }
        t->raw_used = 0u;
    }
#ifdef SLIME_RECORD_HEAP
    if (rec_tls_has_heap(t)) {
        rec_heap_summary_t sum = {
            .peak_over_entry = t->local_peak,
            .transient_allocs = t->transient_allocs,
            .transient_bytes_hi = t->transient_bytes.hi,
            .transient_bytes_lo = t->transient_bytes.lo,
        };
        size_t payload2 = (size_t)t->live_n * sizeof(rec_live_slot_t);
        size_t need = (sizeof(rec_ev_hdr_t) + sizeof(sum) + payload2 + 7u) & ~(size_t)7u;
        rec_slab_t *cur = rec_ensure_cur_locked(need);
        if (cur) {
            uint8_t *dst = cur->data + cur->used;
            rec_ev_hdr_t h = {
                .op = REC_OP_HEAP_BATCH, .flags = 0u, .event_kind = 0u,
                .len1 = (uint32_t)sizeof(sum), .len2 = 0u, .pad = 0u,
                .handle = 0u, .ns = 0u,
            };
            memcpy(dst + sizeof(h), &sum, sizeof(sum));
            size_t cnt = rec_pack_live_slots(t, dst + sizeof(h) + sizeof(sum));
            h.len2 = (uint32_t)(cnt * sizeof(rec_live_slot_t));
            memcpy(dst, &h, sizeof(h));
            cur->used += (sizeof(h) + sizeof(sum) + h.len2 + 7u) & ~(size_t)7u;
        } else {
            rec_tls_reset_heap(t);
        }
        t->local_live = 0u;
        t->local_peak = 0u;
        t->transient_allocs = 0u;
        t->transient_bytes = (rec_u128_t){0u, 0u};
    }
#endif
}

/* Try staging pending TLS heap ops into t->raw (reserving `extra` trailing bytes)
 * so causal order is preserved without acquiring s_q_mu. Returns 0 if t->raw lacks space. */
static int rec_stage_heap_in_tls_extra(rec_tls_t *t, size_t extra) {
#ifdef SLIME_RECORD_HEAP
    size_t avail = REC_TLS_RAW_BYTES - t->raw_used;
    if (!rec_tls_has_heap(t)) return extra <= avail;
    size_t payload2 = (size_t)t->live_n * sizeof(rec_live_slot_t);
    size_t need = (sizeof(rec_ev_hdr_t) + sizeof(rec_heap_summary_t) + payload2 + 7u) & ~(size_t)7u;
    if (need > avail || extra > avail - need) return 0;
    rec_heap_summary_t sum = {
        .peak_over_entry = t->local_peak,
        .transient_allocs = t->transient_allocs,
        .transient_bytes_hi = t->transient_bytes.hi,
        .transient_bytes_lo = t->transient_bytes.lo,
    };
    uint8_t *dst = t->raw + t->raw_used;
    rec_ev_hdr_t h = {
        .op = REC_OP_HEAP_BATCH, .flags = 0u, .event_kind = 0u,
        .len1 = (uint32_t)sizeof(sum), .len2 = 0u, .pad = 0u,
        .handle = 0u, .ns = 0u,
    };
    memcpy(dst + sizeof(h), &sum, sizeof(sum));
    size_t cnt = rec_pack_live_slots(t, dst + sizeof(h) + sizeof(sum));
    h.len2 = (uint32_t)(cnt * sizeof(rec_live_slot_t));
    memcpy(dst, &h, sizeof(h));
    t->local_live = 0u;
    t->local_peak = 0u;
    t->transient_allocs = 0u;
    t->transient_bytes = (rec_u128_t){0u, 0u};
    t->raw_used += (sizeof(h) + sizeof(sum) + h.len2 + 7u) & ~(size_t)7u;
    return 1;
#else
    return extra <= REC_TLS_RAW_BYTES - t->raw_used;
#endif
}

static void rec_enqueue(
    uint8_t op, uint8_t flags, uint16_t event_kind, uint64_t handle, uint64_t ns,
    const rec_store_meta_t *meta, const void *p1, size_t len1, const void *p2, size_t len2) {
    size_t msz = meta ? sizeof(*meta) : 0u;
    size_t need = 0u;
    if (op != REC_OP_NONE) {
        size_t base = sizeof(rec_ev_hdr_t) + msz;
        if (len1 > UINT32_MAX || len2 > UINT32_MAX ||
            len1 > SIZE_MAX - base || len2 > SIZE_MAX - (base + len1) ||
            base + len1 + len2 > SIZE_MAX - 7u ||
            ((base + len1 + len2 + 7u) & ~(size_t)7u) > SIZE_MAX - sizeof(rec_slab_t)) {
            atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
            atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
            return;
        }
        need = (base + len1 + len2 + 7u) & ~(size_t)7u;
    }
    /* Fast TLS staging for ordinary request/DB events including NET_CLOSE;
     * flush immediately on explicit syncs, cross-thread-ordering frees,
     * DB attach, DbConn/DbStmt close (so pooled workers cannot strand close
     * events across exit()), finish, invalidation, or events > 32 KiB TLS raw.
     * Keep t->live intact across DB/copy/accept/close events so request-scoped
     * alloc+free pairs cancel in TLS without triggering REC_OP_FREE locks. */
    int force_flush = (op == REC_OP_NONE || op == REC_OP_FREE ||
                       op == REC_OP_ATTACH_DB || op == REC_OP_FINISH ||
                       op == REC_OP_HEAP_INVALID || need > REC_TLS_RAW_BYTES ||
                       (op == REC_OP_STORE && event_kind == SLIME_EV_HANDLE_CLOSE &&
                        meta && (meta->stmt != 0u || meta->tx == 0u)));
    int need_heap_flush = (op == REC_OP_NET_READ || op == REC_OP_NET_WRITE);
    if (!force_flush) {
        uint64_t epoch = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
        rec_tls_t *t = rec_tls_ensure(epoch);
        if (t && !t->raw) t->raw = (uint8_t *)malloc(REC_TLS_RAW_BYTES);
        if (t && t->raw && (!need_heap_flush ? (need <= REC_TLS_RAW_BYTES - t->raw_used)
                                              : rec_stage_heap_in_tls_extra(t, need))) {
            rec_write_ev_bytes(t->raw + t->raw_used, op, flags, event_kind, handle, ns, meta, p1, len1, p2, len2);
            t->raw_used += need;
            return;
        }
    }
    rec_slab_t *big = NULL;
    if (need > REC_SLAB_BYTES) {
        big = (rec_slab_t *)malloc(sizeof(rec_slab_t) + need);
        if (!big) {
            atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
            atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
            return;
        }
        big->next = NULL;
        big->used = need;
        big->cap = need;
        big->oversized = 1;
        rec_write_ev_bytes(big->data, op, flags, event_kind, handle, ns, meta, p1, len1, p2, len2);
    }
    rec_tls_t *t = s_tls_ptr;
    void *to_free[REC_TLS_FREE_CAP];
    uint32_t free_n = 0u;
    pthread_mutex_lock(&s_q_mu);
    rec_flush_tls_locked(t, to_free, &free_n);
    if (!s_q_active) {
        pthread_mutex_unlock(&s_q_mu);
        rec_release_ptrs(to_free, free_n);
        free(big);
        return;
    }
    if (big) {
        if (s_q_cur && s_q_cur->used > 0u) {
            rec_push_slab_locked(s_q_cur);
            s_q_cur = NULL;
        }
        rec_push_slab_locked(big);
    } else if (need > 0u) {
        rec_slab_t *cur = rec_ensure_cur_locked(need);
        if (cur) {
            rec_write_ev_bytes(cur->data + cur->used, op, flags, event_kind, handle, ns, meta, p1, len1, p2, len2);
            cur->used += need;
        }
    }
    pthread_mutex_unlock(&s_q_mu);
    rec_release_ptrs(to_free, free_n);
}

static void rec_drain_encoder(void) {
    rec_tls_t *t = s_tls_ptr;
    rec_flush_drops_tls(t);
    if (rec_tls_has_any(t)) {
        rec_enqueue(REC_OP_NONE, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
    }
    pthread_mutex_lock(&s_q_mu);
    if (!s_enc_running || !s_q_active) {
        pthread_mutex_unlock(&s_q_mu);
        return;
    }
    if (s_q_cur && s_q_cur->used > 0u) {
        rec_push_slab_locked(s_q_cur);
        s_q_cur = NULL;
    }
    uint64_t target = ++s_q_flush_req;
    s_q_woken = 1;
    pthread_cond_signal(&s_q_not_empty);
    while (s_q_flush_done < target && s_q_active) {
        pthread_cond_wait(&s_q_flush_cv, &s_q_mu);
    }
    pthread_mutex_unlock(&s_q_mu);
}

static void enc_process_slab(const rec_slab_t *s) {
    size_t pos = 0u;
    while (pos < s->used) {
        rec_ev_hdr_t h;
        memcpy(&h, s->data + pos, sizeof(h));
        size_t off = pos + sizeof(h);
        size_t msz = (h.op == REC_OP_STORE) ? sizeof(rec_store_meta_t) : 0u;
        size_t total = (sizeof(h) + msz + h.len1 + h.len2 + 7u) & ~(size_t)7u;
        const uint8_t *p = s->data + off;
        switch (h.op) {
#ifdef SLIME_RECORD_HEAP
            case REC_OP_HEAP_BATCH: {
                rec_heap_summary_t sum;
                memcpy(&sum, p, sizeof(sum));
                size_t cnt = h.len2 / sizeof(rec_live_slot_t);
                const rec_live_slot_t *live = cnt ? (const rec_live_slot_t *)(p + sizeof(sum)) : NULL;
                enc_heap_batch(&sum, live, cnt);
                break;
            }
            case REC_OP_FREE:
                enc_free((const void *)(uintptr_t)h.handle);
                break;
            case REC_OP_HEAP_INVALID:
                enc_heap_invalidate_locked();
                break;
            case REC_OP_HTTP_COPY:
                enc_http_copy_batch(h.handle, h.ns);
                break;
#endif
            case REC_OP_NET_ACCEPT:
                enc_net_accept(h.handle, h.ns);
                break;
            case REC_OP_NET_READ:
                enc_net_read(h.handle, h.len1 ? p : NULL, h.len1, h.ns);
                break;
            case REC_OP_NET_WRITE:
                enc_net_write(h.handle, p, h.len1, h.ns);
                break;
            case REC_OP_NET_CLOSE:
                enc_net_close(h.handle, h.ns);
                break;
#ifdef SLIME_CAP_DB_ACTIVE
            case REC_OP_STORE: {
                rec_store_meta_t meta;
                memcpy(&meta, p, sizeof(meta));
                const uint8_t *payload = h.len1 ? (p + sizeof(meta)) : NULL;
                const char *detail = h.len2 ? (const char *)(p + sizeof(meta) + h.len1) : NULL;
                enc_store_event(&h, &meta, payload, detail);
                break;
            }
            case REC_OP_ATTACH_DB:
                enc_attach_db(h.handle, (int)h.flags, h.ns);
                break;
#endif
            case REC_OP_FINISH:
                flush_archive_locked();
                break;
            default:
                break;
        }
        pos += total;
    }
}

static void *encoder_main(void *arg) {
    (void)arg;
    for (;;) {
        pthread_mutex_lock(&s_q_mu);
        while ((!s_q_head || (!s_q_woken && s_q_queued_bytes < s_q_watermark_bytes))
               && !s_q_stop && s_q_flush_done >= s_q_flush_req) {
            pthread_cond_wait(&s_q_not_empty, &s_q_mu);
        }
        if (s_q_head) {
            rec_slab_t *s = s_q_head;
            s_q_head = s->next;
            if (!s_q_head) {
                s_q_tail = NULL;
                s_q_woken = 0;
            }
            if (s_q_queued_bytes >= s->used) s_q_queued_bytes -= s->used;
            else s_q_queued_bytes = 0u;
            pthread_mutex_unlock(&s_q_mu);
            enc_process_slab(s);
            if (s->oversized) {
                free(s);
            } else {
                pthread_mutex_lock(&s_q_mu);
                s->next = s_q_free;
                s->used = 0u;
                s_q_free = s;
                /* Broadcast so all blocked producers re-check s_q_cur/s_q_free;
                 * a single signal can leave peers stranded if the woken thread
                 * finishes without refilling the slab. */
                pthread_cond_broadcast(&s_q_not_full);
                pthread_mutex_unlock(&s_q_mu);
            }
            continue;
        }
        if (s_q_flush_done < s_q_flush_req) {
            if (s_q_cur && s_q_cur->used > 0u) {
                rec_push_slab_locked(s_q_cur);
                s_q_cur = NULL;
                pthread_mutex_unlock(&s_q_mu);
                continue;
            }
            s_q_flush_done = s_q_flush_req;
            pthread_cond_broadcast(&s_q_flush_cv);
            pthread_mutex_unlock(&s_q_mu);
            continue;
        }
        if (s_q_stop) {
            if (s_q_cur && s_q_cur->used > 0u) {
                rec_push_slab_locked(s_q_cur);
                s_q_cur = NULL;
                pthread_mutex_unlock(&s_q_mu);
                continue;
            }
            pthread_mutex_unlock(&s_q_mu);
            break;
        }
        pthread_mutex_unlock(&s_q_mu);
    }
    flush_archive_locked();
    return NULL;
}

static void free_slab_list(rec_slab_t *s) {
    while (s) {
        rec_slab_t *next = s->next;
        free(s);
        s = next;
    }
}

static void on_exit_flush(void) {
    pthread_mutex_lock(&s_life_mu);
    if (!s_enc_running && !s_rec_enabled && !s_frames && !s_tail.data) {
        pthread_mutex_unlock(&s_life_mu);
        return;
    }
    atomic_store_explicit(&slime_record_enabled, 0, memory_order_seq_cst);
    atomic_store_explicit(&slime_record_events_active, 0, memory_order_seq_cst);
    atomic_store_explicit(&slime_record_heap_active, 0, memory_order_seq_cst);
    rec_tls_t *t = s_tls_ptr;
    rec_flush_drops_tls(t);
    if (s_enc_running) {
        void *to_free[REC_TLS_FREE_CAP];
        uint32_t free_n = 0u;
        pthread_mutex_lock(&s_q_mu);
        rec_flush_tls_locked(t, to_free, &free_n);
        s_q_active = 0;
        s_q_stop = 1;
        s_q_woken = 1;
        pthread_cond_broadcast(&s_q_not_empty);
        pthread_cond_broadcast(&s_q_not_full);
        pthread_cond_broadcast(&s_q_flush_cv);
        pthread_mutex_unlock(&s_q_mu);
        rec_release_ptrs(to_free, free_n);

        (void)pthread_join(s_enc_thread, NULL);
        s_enc_running = 0;
    } else {
        if (rec_tls_has_free_q(t)) {
            void *to_free[REC_TLS_FREE_CAP];
            uint32_t free_n = 0u;
            pthread_mutex_lock(&s_q_mu);
            rec_flush_tls_locked(t, to_free, &free_n);
            pthread_mutex_unlock(&s_q_mu);
            rec_release_ptrs(to_free, free_n);
        }
        flush_archive_locked();
    }

    pthread_mutex_lock(&s_pub_mu);
#ifdef SLIME_CAP_DB_ACTIVE
    s_pub_active = 0;
#endif
    clear_strings_raw(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
    clear_deny_matcher(&s_deny_matcher);
    memset(s_public_labels_cold, 0, sizeof(s_public_labels_cold));
    pthread_mutex_unlock(&s_pub_mu);

    s_tail = (json_buf){0};
    for (size_t i = 0; i < s_frames_len; i++)
        if (!s_frames[i].borrowed) free(s_frames[i].json);
    clear_strings_raw(&s_redacted_fields, &s_redacted_len, &s_redacted_cap);
#ifdef SLIME_CAP_DB_ACTIVE
    clear_prefixes_locked();
#endif
    free(s_frames);
    s_frames = NULL;
    s_frames_len = 0u;
    s_frames_cap = 0u;
    for (size_t i = 0; i < SLIME_REC_MAX_CONNS; i++) {
        free(s_conns[i].rx);
        free(s_conns[i].tx);
        memset(&s_conns[i], 0, sizeof(s_conns[i]));
    }
#ifdef SLIME_RECORD_HEAP
    s_window_count = 0;
    heap_clear_locked();
#endif
    free_slab_list(s_q_free); s_q_free = NULL;
    free_slab_list(s_q_cur);  s_q_cur = NULL;
    free_slab_list(s_q_head); s_q_head = s_q_tail = NULL;
    s_q_alloc_slabs = 0u;
    s_q_queued_bytes = 0u;
    s_q_woken = 0;
    s_rec_enabled = 0;
    pthread_mutex_unlock(&s_life_mu);
}

static void register_atexit_once(void) {
    atexit(on_exit_flush);
}

void slime_runtime_record_note_exit(int code) {
    if (code != 0) atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
}

void slime_runtime_record_finish(int failed) {
    if (failed) atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
    pthread_mutex_lock(&s_life_mu);
    if (s_enc_running) {
        rec_enqueue(REC_OP_FINISH, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
        rec_drain_encoder();
    } else {
        flush_archive_locked();
    }
    pthread_mutex_unlock(&s_life_mu);
}

static pthread_once_t s_mu_once = PTHREAD_ONCE_INIT;
static void init_recorder_mutexes(void) {
#if defined(__linux__) && defined(PTHREAD_MUTEX_ADAPTIVE_NP)
    init_adaptive_mutex(&s_q_mu);
#ifdef SLIME_RECORD_HEAP
    init_adaptive_mutex(&s_heap_mu);
#endif
#ifdef SLIME_CAP_DB_ACTIVE
    init_adaptive_mutex(&s_prefix_mu);
#endif
#endif
}

void slime_runtime_record_init(int argc, char **argv) {
    const char *policy = getenv("SLIME_RECORD_POLICY");
    const char *out = getenv("SLIME_RECORD_OUT");
    int has_policy = 0, has_out = 0;
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--") == 0) break;
        int is_policy = strcmp(argv[i], "--record-policy") == 0;
        if (!is_policy && strcmp(argv[i], "--record-out") != 0) continue;
        if (i + 1 >= argc || !argv[i + 1][0] || !strncmp(argv[i + 1], "--", 2)
            || (is_policy ? has_policy : has_out)) {
            fputs("slime: recording disabled, invalid recorder arguments\n", stderr);
            return;
        }
        if (is_policy) { policy = argv[++i]; has_policy = 1; }
        else { out = argv[++i]; has_out = 1; }
    }
    if (!out || out[0] == '\0') return;
    pthread_once(&s_mu_once, init_recorder_mutexes);
    pthread_once(&s_deny_once, init_deny_matcher_once);
    pthread_mutex_lock(&s_life_mu);
    if (s_enc_running || s_rec_enabled) {
        pthread_mutex_unlock(&s_life_mu);
        return;
    }
    s_frame_budget = SLIME_REC_MAX_BYTES;
    s_event_budget = SIZE_MAX;
    pthread_mutex_lock(&s_pub_mu);
    memset(s_public_labels, 0, sizeof(s_public_labels));
    memset(s_public_labels_cold, 0, sizeof(s_public_labels_cold));
    s_retention_enabled = 0;
    atomic_store_explicit(&s_frame_full, 0, memory_order_release);
    s_rec_mode = 2; /* default all when --record-out supplied */
    if (policy) parse_policy_file(policy);
    else rebuild_deny_matcher();
    if (s_rec_mode == 0 || strlen(out) >= sizeof(s_out_path)) {
        clear_strings(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
        pthread_mutex_unlock(&s_pub_mu);
        pthread_mutex_unlock(&s_life_mu);
        if (strlen(out) >= sizeof(s_out_path))
            fputs("slime: recording disabled, output path too long\n", stderr);
        return;
    }
#ifdef SLIME_CAP_DB_ACTIVE
    s_pub_active = 1;
#endif
    pthread_mutex_unlock(&s_pub_mu);

    memcpy(s_out_path, out, strlen(out) + 1u);
    s_rec_enabled = 1;
#ifdef SLIME_RECORD_HEAP
    s_heap_epoch = s_heap_live = 0;
    s_global_alloc_count = 0u;
    s_global_alloc_bytes = (rec_u128_t){0u, 0u};
    s_global_copy_ops = (rec_u128_t){0u, 0u};
    s_global_copy_bytes = (rec_u128_t){0u, 0u};
    s_heap_invalid = 0;
    s_window_count = 0;
#endif
    s_rec_flushed = 0;
    s_rec_failed = 0;
    s_rec_complete = 1;
    s_rec_dropped_events = 0u;
    s_rec_dropped_bytes = 0u;
    s_rec_bytes = 0u;
    s_incomplete_reason[0] = '\0';
    s_active_requests = 0;
    sync_active_requests_locked();
    s_sole_request = NULL;
    s_saw_http = 0;
    s_http_req_counter = 0u;
    memset(s_conns, 0, sizeof(s_conns));
    memset(s_pending, 0, sizeof(s_pending));

    rec_sync_queue_limits(s_frame_budget);
    pthread_mutex_lock(&s_q_mu);
    s_q_free = NULL;
    s_q_cur = NULL;
    s_q_head = s_q_tail = NULL;
    s_q_alloc_slabs = 0u;
    s_q_queued_bytes = 0u;
    s_q_woken = 0;
    s_q_stop = 0;
    s_q_flush_req = s_q_flush_done = 0u;
    s_q_active = 1;
    atomic_fetch_add_explicit(&s_q_epoch, 1u, memory_order_release);
    if (pthread_create(&s_enc_thread, NULL, encoder_main, NULL) != 0) {
        s_q_active = 0;
        pthread_mutex_unlock(&s_q_mu);
        pthread_mutex_lock(&s_pub_mu);
#ifdef SLIME_CAP_DB_ACTIVE
        s_pub_active = 0;
#endif
        clear_strings_raw(&s_extra_deny, &s_extra_deny_len, &s_extra_deny_cap);
        clear_deny_matcher(&s_deny_matcher);
        pthread_mutex_unlock(&s_pub_mu);
        s_rec_enabled = 0;
        fputs("slime: recording disabled, encoder thread creation failed\n", stderr);
        pthread_mutex_unlock(&s_life_mu);
        return;
    }
    s_enc_running = 1;
    pthread_mutex_unlock(&s_q_mu);

    atomic_store_explicit(&slime_record_enabled, 1, memory_order_seq_cst);
    atomic_store_explicit(&slime_record_events_active, 1, memory_order_seq_cst);
    sync_heap_active_locked(1, 0, 0);
    pthread_once(&s_atexit_once, register_atexit_once);
    pthread_mutex_unlock(&s_life_mu);
}

static rec_conn_t *find_or_alloc_conn_locked(uint64_t h, int create) {
    /* O(1) hit path indexed by packed 1-based socket slot ID. On miss, scan
     * so mixed synthetic handle IDs can never allocate duplicate entries. */
    uint32_t slot = (uint32_t)(h & 0xffffffffu);
    rec_conn_t *preferred = (slot >= 1u && slot <= SLIME_REC_MAX_CONNS) ? &s_conns[slot - 1u] : NULL;
    if (preferred && preferred->used && preferred->handle == h) return preferred;
    rec_conn_t *free_slot = (preferred && !preferred->used) ? preferred : NULL;
    for (size_t i = 0; i < SLIME_REC_MAX_CONNS; i++) {
        if (s_conns[i].used && s_conns[i].handle == h) return &s_conns[i];
        if (!s_conns[i].used && !free_slot) free_slot = &s_conns[i];
    }
    if (create && free_slot) {
        memset(free_slot, 0, sizeof(*free_slot));
        free_slot->used = 1;
        free_slot->handle = h;
        return free_slot;
    }
    return NULL;
}

static void conn_append_buf_locked(
    uint8_t **buf, size_t *len, size_t *cap, int *overflow, const uint8_t *src, size_t n) {
    if (*overflow || n == 0u) return;
    if (n > SLIME_REC_HTTP_CAP - *len) {
        *overflow = 1;
        return;
    }
    if (*len + n > *cap) {
        size_t ncap = (*cap) ? (*cap * 2u) : 1024u;
        while (ncap < *len + n) ncap *= 2u;
        if (ncap > SLIME_REC_HTTP_CAP) ncap = SLIME_REC_HTTP_CAP;
        uint8_t *nb = (uint8_t *)realloc(*buf, ncap);
        if (!nb) {
            *overflow = 1;
            return;
        }
        *buf = nb;
        *cap = ncap;
    }
    memcpy(*buf + *len, src, n);
    *len += n;
}

static const uint8_t *find_hdr_end(const uint8_t *buf, size_t len) {
    if (len < 4u) return NULL;
    const uint8_t *p = buf;
    const uint8_t *end = buf + len - 3u;
    while (p < end) {
        const uint8_t *r = (const uint8_t *)memchr(p, '\r', (size_t)(end - p));
        if (!r) return NULL;
        if (r[1] == '\n' && r[2] == '\r' && r[3] == '\n') return r + 4u;
        p = r + 1u;
    }
    return NULL;
}

/* Keep the historical body's first Content-Length for replay. A heap
 * interval additionally needs unambiguous framing, never a chunked prefix. */
static long parse_content_length(const uint8_t *buf, size_t hdr_len, int response, int *exact) {
    int found = 0;
    long length = 0;
    *exact = 1;
    size_t i = 0u;
    while (i < hdr_len && buf[i] != '\n') i++;
    if (i < hdr_len) i++;
    while (i < hdr_len) {
        size_t ls = i;
        while (i < hdr_len && buf[i] != '\n') i++;
        size_t le = i;
        if (le > ls && buf[le - 1u] == '\r') le--;
        if (i < hdr_len) i++;
        /* Reject folded or malformed fields instead of interpreting
         * their trailing bytes as the start of another exchange. */
        if (le > ls) {
            size_t key = ls;
            while (key < le && buf[key] != ':') {
                if (buf[key] <= ' ' || buf[key] >= 127) *exact = 0;
                key++;
            }
            if (key == ls || key == le) *exact = 0;
        }
        if (le - ls >= 18u && strncasecmp((const char *)(buf + ls), "Transfer-Encoding:", 18u) == 0)
            *exact = 0;
        if (le - ls >= 15u && strncasecmp((const char *)(buf + ls), "Content-Length:", 15u) == 0) {
            size_t p = ls + 15u;
            while (p < le && (buf[p] == ' ' || buf[p] == '\t')) p++;
            char tmp[32];
            size_t tl = (le - p < 31u) ? (le - p) : 31u;
            memcpy(tmp, buf + p, tl);
            tmp[tl] = '\0';
            char *end = NULL;
            long v = strtol(tmp, &end, 10);
            if (found || p == le || !isdigit(buf[p]) || le - p != tl || v > SLIME_REC_HTTP_CAP)
                *exact = 0;
            if (!found && end != tmp && v >= 0) {
                found = 1;
                length = v;
            }
            while (*end == ' ' || *end == '\t') ++end;
            if (end != tmp + tl) *exact = 0;
        }
    }
    if (response && !found) *exact = 0;
    return length;
}

/* Borrow callback bytes only for a single, exactly framed message with
 * no buffered or overlapping exchange. Keep the same size limit as the
 * assembly buffers. Partial messages and pipelines still use their FIFO. */
static size_t whole_http_header(const rec_conn_t *c, const uint8_t *buf, size_t n, int response) {
    if (n > SLIME_REC_HTTP_CAP || c->rx_len || c->tx_len || c->rx_overflow || c->tx_overflow ||
        c->next || c->pipelined || c->overlapping_tail || c->req_emitted != response ||
        (response && !c->reusable)) return 0;
    const uint8_t *end = find_hdr_end(buf, n);
    if (!end) return 0;
    size_t hlen = (size_t)(end - buf);
    int exact;
    size_t clen = (size_t)parse_content_length(buf, hlen, response, &exact);
    return exact && clen == n - hlen ? hlen : 0;
}

static char *finish_event_locked(json_buf *mem) {
    char *json = json_finish(mem);
    if (!json) {
        s_rec_complete = 0;
        atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
        strcpy(s_incomplete_reason, mem->failed == JSON_BAD_SNAPSHOT ? "invalid_store_snapshot" : "recorder_oom");
    }
    return json;
}

static void begin_event(json_buf *mem, uint16_t kind, const char *name,
                        uint64_t handle, int present, uint64_t ns) {
    /* A failed reservation is only a missed optimization. The ordinary
     * builder still gets to try its smaller initial allocation. */
    enum { BLOCK = 65536 };
    if (s_tail.cap >= 512u) {
        *mem = s_tail;
    } else if (!s_frame_full && s_frames_len < s_event_budget &&
               s_frame_budget >= s_rec_bytes + BLOCK && s_event_budget - s_frames_len >= 16u) {
        mem->data = malloc(BLOCK);
        if (mem->data) mem->cap = BLOCK;
    } else if (!s_frame_full && s_frames_len < s_event_budget &&
               s_frame_budget >= s_rec_bytes + 16384u && s_event_budget - s_frames_len >= 16u) {
        mem->data = malloc(16384u);
        if (mem->data) mem->cap = 16384u;
    }
    json_text(mem, "{\"callers\":[],\"handle\":");
    if (present) {
        json_text(mem, "{\"gen\":");
        json_uint(mem, handle >> 32);
        json_text(mem, ",\"packed\":");
        json_uint(mem, handle);
        json_text(mem, ",\"slot\":");
        json_uint(mem, (uint32_t)handle);
        json_char(mem, '}');
    } else {
        json_text(mem, "null");
    }
    json_text(mem, ",\"kind\":");
    json_uint(mem, kind);
    json_text(mem, ",\"kind_name\":\"");
    json_text(mem, name);
    json_text(mem, "\",\"monotonic_ns\":");
    json_uint(mem, ns);
    json_text(mem, ",\"payload\":");
}

static void finish_handle_event_locked(json_buf *mem, uint16_t kind, const char *req_id) {
    json_text(mem, ",\"request_id\":");
    json_escape_append(mem, req_id ? req_id : "", req_id ? strlen(req_id) : 0u);
    json_text(mem, ",\"seq\":");
    json_uint(mem, s_rec_seq);
    json_text(mem, ",\"span\":null,\"task_id\":0}");
    if (finish_event_locked(mem)) push_frame_locked(kind, mem);
}

/* Once full, preserve the number of omitted events without allocating or
 * serializing discarded frames. Only their header size is known. */
static void drop_unbuilt_frame_locked(void) {
    atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
    atomic_fetch_add_explicit(&s_rec_dropped_bytes, 22u, memory_order_relaxed);
}

static inline void drop_unbuilt_frame_fast(void) {
    rec_tls_t *t = s_tls_ptr;
    if (__builtin_expect(t != NULL, 1)) {
        uint64_t epoch = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
        if (__builtin_expect(t->epoch != epoch, 0)) t = rec_tls_ensure(epoch);
        if (__builtin_expect(t != NULL, 1)) {
            t->drop_ev += 1u;
            t->drop_by += 22u;
            if (__builtin_expect(t->drop_ev >= REC_TLS_DROP_BATCH, 0)) rec_flush_drops_tls(t);
            return;
        }
    }
    drop_unbuilt_frame_locked();
}

/* Decode escapes only for matching field names. Keep original spelling in
 * the captured JSON. Decoded UTF-8 never exceeds the encoded key length. */
static int decode_json_key(const uint8_t *key, size_t len, char *decoded, size_t *written) {
    size_t n = 0;
    uint32_t high = 0;
    for (size_t i = 0; i < len; i++) {
        if (high && (key[i] != '\\' || i + 1 >= len || key[i + 1] != 'u')) return 0;
        if (key[i] != '\\') {
            if (key[i] < 0x20) return 0;
            decoded[n++] = (char)key[i];
            continue;
        }
        if (++i == len) return 0;
        if (key[i] != 'u') {
            static const char codes[] = "\"\\/bfnrt";
            const char *code = strchr(codes, key[i]);
            if (!key[i] || !code) return 0;
            decoded[n++] = "\"\\/\b\f\n\r\t"[code - codes];
            continue;
        }
        if (len - i < 5u) return 0;
        uint32_t cp = 0;
        for (int digit = 0; digit < 4; digit++) {
            int c = tolower(key[++i]);
            if (!isxdigit(c)) return 0;
            cp = 16u * cp + (unsigned)(c <= '9' ? c - '0' : c - 'a' + 10);
        }
        if (high) {
            if (cp < 0xdc00u || cp > 0xdfffu) return 0;
            cp = 0x10000u + ((high - 0xd800u) << 10) + (cp - 0xdc00u);
            high = 0;
        } else if (cp >= 0xd800u && cp <= 0xdbffu) {
            high = cp;
            continue;
        } else if (!cp || (cp >= 0xdc00u && cp <= 0xdfffu)) {
            return 0;
        }
        if (cp <= 0x7fu) {
            decoded[n++] = (char)cp;
            continue;
        }
        if (cp <= 0x7ffu) {
            decoded[n++] = (char)(0xc0u | (cp >> 6));
        } else {
            if (cp <= 0xffffu) {
                decoded[n++] = (char)(0xe0u | (cp >> 12));
            } else {
                decoded[n++] = (char)(0xf0u | (cp >> 18));
                decoded[n++] = (char)(0x80u | ((cp >> 12) & 63u));
            }
            decoded[n++] = (char)(0x80u | ((cp >> 6) & 63u));
        }
        decoded[n++] = (char)(0x80u | (cp & 63u));
    }
    *written = n;
    return !high;
}

static int redact_key_ex(const uint8_t *key, size_t len, rec_notes_t *notes) {
    const char *name = (const char *)key;
    char *decoded = NULL;
    if (memchr(key, '\\', len) || memchr(key, 0, len)) {
        decoded = malloc(len);
        if (!decoded || !decode_json_key(key, len, decoded, &len)) {
            free(decoded);
            if (notes) notes_redact(notes, "escaped_key", 11u);
            else record_redacted_field_locked("escaped_key", 11u);
            return 1;
        }
        name = decoded;
    }
    int denied = notes ? tls_denied_label(name, len) : denied_label_locked(name, len);
    if (denied) {
        if (notes) notes_redact(notes, name, len);
        else record_redacted_field_locked(name, len);
    }
    free(decoded);
    return denied;
}

/* Return the offset after the closing quote, or len for a truncated string. */
static size_t string_end(const uint8_t *body, size_t len, size_t i) {
    for (i++; i < len; i++) {
        if (body[i] == '"') return i + 1;
        if (body[i] == '\\' && i + 1 < len) i++;
    }
    return len;
}

/* A denied key covers its entire value, including all container children.
 * Strings may contain punctuation, so only count structural delimiters. */
static size_t redacted_value_end(const uint8_t *body, size_t len, size_t i) {
    size_t depth = 0;
    while (i < len) {
        uint8_t c = body[i];
        if (c == '"') {
            i = string_end(body, len, i);
            continue;
        }
        if (!depth && (c == ',' || c == '}' || c == ']')) break;
        if (c == '{' || c == '[') depth++;
        if (c == '}' || c == ']') depth--;
        i++;
    }
    return i;
}

/* Decode names only. A malformed or ambiguous escape cannot establish
 * that a field is public. Never persist fragments of a sensitive query. */
static int private_query_ex(const char *text, size_t len, rec_notes_t *notes) {
    const char *query = memchr(text, '?', len);
    if (!query) return 0;
    if (denies_field("query")) return 1;
    const char *end = text + len;
    char name[256];
    const char *p = query + 1;
    while (p < end) {
        size_t n = 0;
        while (p < end && *p != '=' && *p != '&' && *p != ';') {
            unsigned char c = (unsigned char)*p++;
            if (c == '%') {
                if (end - p < 2 || !isxdigit((unsigned char)p[0]) || !isxdigit((unsigned char)p[1])) return 1;
                char hex[] = {p[0], p[1], 0};
                c = (unsigned char)strtoul(hex, NULL, 16);
                if (!c || strchr("%&;=?", c)) return 1;
                p += 2;
            } else if (c == '+') {
                c = ' ';
            }
            if (n == sizeof(name)) return 1;
            name[n++] = (char)c;
        }
        if (notes ? tls_denied_label(name, n) : denied_label_locked(name, n)) return 1;
        while (p < end && *p != '&' && *p != ';') p++;
        if (p < end) p++;
    }
    return 0;
}

static void write_redacted_body_ex(
    json_buf *mem, const uint8_t *body, size_t body_len, int hide, rec_notes_t *notes) {
    if (body_len == 0u) {
        json_text(mem, "\"\"");
        return;
    }
    if (hide || denies_field("raw_body")) {
        if (notes) {
            notes_redact(notes, "raw_body", 8u);
            if (!notes->incomplete) strcpy(notes->reason, "redacted_body");
            notes->incomplete = 1;
        } else {
            record_redacted_field_locked("raw_body", 8u);
            if (s_rec_complete) strcpy(s_incomplete_reason, "redacted_body");
            s_rec_complete = 0;
        }
        json_text(mem, "\"<REDACTED>\"");
        return;
    }
    if (!memchr(body, '"', body_len)) {
        json_char(mem, '"');
        json_string_content(mem, (const char *)body, body_len);
        json_char(mem, '"');
        return;
    }
    /* Stream only approved spans, escaping once for the containing frame. */
    json_char(mem, '"');
    size_t i = 0u, copy_from = 0u;
    while (i < body_len) {
        if (body[i] != '"') { i++; continue; }
        size_t key = i + 1;
        i = string_end(body, body_len, i);
        size_t colon = i;
        while (colon < body_len && isspace(body[colon])) colon++;
        if (colon == body_len || body[colon] != ':' || !redact_key_ex(body + key, i - key - 1, notes)) continue;
        i = colon + 1;
        while (i < body_len && isspace(body[i])) i++;
        json_string_content(mem, (const char *)body + copy_from, i - copy_from);
        json_text(mem, "\\\"<REDACTED>\\\"");
        i = redacted_value_end(body, body_len, i);
        copy_from = i;
    }
    json_string_content(mem, (const char *)body + copy_from, body_len - copy_from);
    json_char(mem, '"');
}

static void write_redacted_body_locked(json_buf *mem, const uint8_t *body, size_t body_len, int hide) {
    write_redacted_body_ex(mem, body, body_len, hide, NULL);
}

static void end_request_locked(rec_conn_t *c) {
    if (!c->active) return;
#ifdef SLIME_RECORD_HEAP
    pthread_mutex_lock(&s_heap_mu);
    retire_window_locked(c);
    pthread_mutex_unlock(&s_heap_mu);
#endif
    c->active = 0;
    --s_active_requests;
    sync_active_requests_locked();
    if (s_sole_request == c->req_id) s_sole_request = NULL;
}

static void http_gap_locked(const char *reason) {
    if (s_rec_complete) snprintf(s_incomplete_reason, sizeof(s_incomplete_reason), "%s", reason);
    s_rec_complete = 0;
    atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
}

/* Reset message identity, privacy flags, EOF and per-request heap counters.
 * The socket and the two bounded buffer allocations survive keep-alive. */
static void next_request_locked(rec_conn_t *c) {
    *c = (rec_conn_t){
        .used = 1, .handle = c->handle,
        .rx = c->rx, .rx_cap = c->rx_cap, .rx_len = c->rx_len,
        .overlapping_tail = c->overlapping_tail,
        .tx = c->tx, .tx_cap = c->tx_cap,
    };
}

static void enc_net_accept(uint64_t handle, uint64_t ns) {
    if (!s_rec_enabled) return;
    if (!find_or_alloc_conn_locked(handle, 1)) http_gap_locked("connection_limit_exceeded");
    if (recording_full()) { drop_unbuilt_frame_locked(); return; }
    json_buf frame = {0};
    begin_event(&frame, SLIME_EV_HANDLE_OPEN, "HandleOpen", handle, 1, ns);
    json_text(&frame, "{\"handle_kind\":\"NetConn\"}");
    finish_handle_event_locked(&frame, SLIME_EV_HANDLE_OPEN, "");
}

/* The proof driver binds its client before connect and publishes that port
 * in network byte order next to its private recording. Keep this control
 * channel out of both application HTTP bytes and the public Net ABI. */
int slime_runtime_record_replay_peer(uint16_t port) {
    const char *recording = getenv("SLIME_RECORD_OUT");
    if (!recording || strlen(recording) >= sizeof(s_out_path)) return -1;
    char path[sizeof(s_out_path) + sizeof(".peer")];
    snprintf(path, sizeof(path), "%s.peer", recording);
    int fd = open(path, O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) return -1;
    uint8_t bytes[2];
    struct stat st;
    int valid = fstat(fd, &st) == 0 && S_ISREG(st.st_mode)
        && read(fd, bytes, sizeof(bytes)) == (ssize_t)sizeof(bytes);
    close(fd);
    if (!valid) return -1;
    return port == ((uint16_t)bytes[0] << 8 | bytes[1]);
}

void slime_runtime_record_net_accept(uint64_t handle) {
    if (!atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    if (rec_full_quiesced()) { drop_unbuilt_frame_fast(); return; }
    rec_enqueue(REC_OP_NET_ACCEPT, 0u, 0u, handle, mono_ns(), NULL, NULL, 0u, NULL, 0u);
}

/* Serialize RequestStart payload from immutable message bytes. When notes != NULL,
 * runs completely outside s_rec_mu using the thread-local label cache. */
static void build_request_payload(
    json_buf *mem, const uint8_t *rx, size_t hlen, size_t clen, int exact,
    char req_id_out[128], int *pipeline_ok_out, int *private_target_out, rec_notes_t *notes) {
    size_t rl_end = 0u;
    while (rl_end < hlen && rx[rl_end] != '\r' && rx[rl_end] != '\n') rl_end++;
    const char *m_ptr = (const char *)rx;
    size_t m_len = 0u;
    while (m_len < rl_end && rx[m_len] != ' ') m_len++;
    size_t p_start = (m_len < rl_end) ? (m_len + 1u) : rl_end;
    size_t p_end = p_start;
    while (p_end < rl_end && rx[p_end] != ' ') p_end++;

    *pipeline_ok_out = exact && m_len && p_end > p_start && rl_end - p_end == 9u
        && !memcmp(rx + p_end, " HTTP/1.1", 9u)
        && !(m_len == 4 && !memcmp(rx, "HEAD", 4))
        && !(m_len == 7 && !memcmp(rx, "CONNECT", 7));
    req_id_out[0] = '\0';
    int priv = 0;

    json_text(mem, "{\"method\":");
    json_escape_append(mem, m_ptr, m_len);
    json_text(mem, ",\"path\":");
    const char *path = (const char *)rx + p_start;
    size_t path_len = p_end - p_start;
    int hide_path = denies_field("path");
    if (hide_path) {
        priv = 1;
        if (notes) {
            notes->force_reason = 1;
            notes->incomplete = 1;
            strcpy(notes->reason, "redacted_path");
            notes_redact(notes, "path", 4u);
            notes_redact(notes, "headers", 7u);
        } else {
            s_rec_complete = 0;
            strcpy(s_incomplete_reason, "redacted_path");
            record_redacted_field_locked("path", 4u);
            record_redacted_field_locked("headers", 7u);
        }
        json_text(mem, "\"<REDACTED>\"");
    } else if (private_query_ex(path, path_len, notes)) {
        priv = 1;
        if (notes) {
            notes->force_reason = 1;
            notes->incomplete = 1;
            strcpy(notes->reason, "redacted_query");
            notes_redact(notes, "query", 5u);
        } else {
            s_rec_complete = 0;
            strcpy(s_incomplete_reason, "redacted_query");
            record_redacted_field_locked("query", 5u);
        }
        json_text(mem, "\"<REDACTED>\"");
    } else {
        json_escape_append(mem, path, path_len);
    }
    json_text(mem, ",\"headers\":{");
    size_t hi = (rl_end < hlen && rx[rl_end] == '\r') ? rl_end + 2u : rl_end + 1u;
    int first_h = 1;
    while (!hide_path && hi < hlen) {
        size_t ls = hi;
        while (hi < hlen && rx[hi] != '\n') hi++;
        size_t le = hi;
        if (le > ls && rx[le - 1u] == '\r') le--;
        if (hi < hlen) hi++;
        if (le == ls) break;
        size_t col = ls;
        while (col < le && rx[col] != ':') col++;
        if (col == le) continue;
        const char *hn = (const char *)(rx + ls);
        size_t hnl = col - ls;
        size_t vs = col + 1u;
        while (vs < le && (rx[vs] == ' ' || rx[vs] == '\t')) vs++;
        const char *hv = (const char *)(rx + vs);
        size_t hvl = le - vs;
        int hide_url = private_query_ex(hv, hvl, notes);
        if (hide_url) {
            priv = 1;
            if (notes) {
                notes->force_reason = 1;
                notes->incomplete = 1;
                strcpy(notes->reason, "redacted_query");
                notes_redact(notes, "query", 5u);
            } else {
                s_rec_complete = 0;
                strcpy(s_incomplete_reason, "redacted_query");
                record_redacted_field_locked("query", 5u);
            }
        }
        int denied = hide_url || (notes ? tls_denied_label(hn, hnl) : denied_label_locked(hn, hnl));
        int identity = hnl == 12u && strncasecmp(hn, "X-Request-Id", 12u) == 0 && hvl > 0u;
        if (identity && (req_id_out[0] || hvl >= 128u || memchr(hv, 0, hvl))) {
            *pipeline_ok_out = 0;
            if (notes) notes->ambiguous_id = 1;
            else http_gap_locked("ambiguous_request_identity");
        }
        if (identity && denied) {
            if (notes) {
                notes->force_reason = 1;
                notes->incomplete = 1;
                strcpy(notes->reason, "redacted_request_id");
            } else {
                s_rec_complete = 0;
                strcpy(s_incomplete_reason, "redacted_request_id");
            }
        } else if (identity) {
            size_t copy = (hvl < 127u) ? hvl : 127u;
            memcpy(req_id_out, hv, copy);
            req_id_out[copy] = '\0';
        }
        if (!first_h) json_char(mem, ',');
        first_h = 0;
        json_escape_append(mem, hn, hnl);
        json_char(mem, ':');
        if (denied) {
            if (notes) notes_redact(notes, hn, hnl);
            else record_redacted_field_locked(hn, hnl);
            json_text(mem, "\"<REDACTED>\"");
        } else {
            json_escape_append(mem, hv, hvl);
        }
    }
    json_text(mem, "},\"body\":");
    write_redacted_body_ex(mem, rx + hlen, clen, priv, notes);
    json_text(mem, ",\"raw_len\":");
    json_uint(mem, hlen + clen);
    json_char(mem, '}');
    *private_target_out = priv;
}

static void start_heap_window_locked(rec_conn_t *c) {
#ifdef SLIME_RECORD_HEAP
    pthread_mutex_lock(&s_heap_mu);
    if (c->reusable) {
        uint64_t start_epoch = s_heap_epoch;
        if (s_heap_epoch == UINT64_MAX) {
            s_heap_invalid = 1;
            sync_heap_active_locked(s_rec_enabled, recording_full(), 1);
        } else {
            start_epoch = ++s_heap_epoch;
        }
        size_t idx = s_window_count++;
        s_heap_windows[idx] = c;
        s_win_state[idx] = (heap_win_t){
            .new_live = 0u, .new_peak = 0u, .peak = s_heap_live, .start_epoch = start_epoch,
        };
        c->heap_index = idx + 1u;
    }
    c->heap_start = s_heap_live;
    c->heap_count_start = s_global_alloc_count;
    c->heap_bytes_start_hi = s_global_alloc_bytes.hi;
    c->heap_bytes_start_lo = s_global_alloc_bytes.lo;
    c->copy_ops_start_hi = s_global_copy_ops.hi;
    c->copy_ops_start_lo = s_global_copy_ops.lo;
    c->copy_bytes_start_hi = s_global_copy_bytes.hi;
    c->copy_bytes_start_lo = s_global_copy_bytes.lo;
    c->heap_overflow = 0;
    c->has_retired_snap = 0;
    pthread_mutex_unlock(&s_heap_mu);
#else
    (void)c;
#endif
}

static int record_request_locked(rec_conn_t *head, rec_conn_t *c,
                                 const uint8_t *rx, size_t hlen, size_t clen, int exact, uint64_t ns) {
    if (recording_full()) {
        /* Keep HTTP message boundaries for partial reads and pipelining.
         * There will be no more retained frames needing request IDs. */
        s_saw_http = 1;
        c->req_emitted = 1;
        c->reusable = exact && !c->resp_emitted;
        if (!c->reusable) http_gap_locked("ambiguous_request_framing");
        drop_unbuilt_frame_locked();
        return 1;
    }
    uint64_t handle = head->handle;
    json_buf frame = {0};
    begin_event(&frame, SLIME_EV_REQUEST_START, "RequestStart", handle, 1, ns);
    int pipeline_ok = 0, priv = 0;
    build_request_payload(&frame, rx, hlen, clen, exact, c->req_id, &pipeline_ok, &priv, NULL);
    c->pipeline_ok = pipeline_ok;
    c->private_target = priv;
    if (!c->req_id[0]) c->pipeline_ok = 0;
    if (c != head) {
        for (rec_conn_t *prev = head; prev; prev = prev->next) {
            if (!prev->pipeline_ok || !c->pipeline_ok || !strcmp(prev->req_id, c->req_id)) {
                if (!frame.borrowed) free(frame.data);
                return 0;
            }
        }
    }
    if (c->req_id[0] == '\0') {
        s_http_req_counter++;
        snprintf(c->req_id, sizeof(c->req_id), "req_%llu", (unsigned long long)s_http_req_counter);
    }
    c->req_emitted = 1;
    s_saw_http = 1;
    c->reusable = exact && !c->resp_emitted;
    if (!c->reusable) http_gap_locked("ambiguous_request_framing");
    c->active = 1;
    s_sole_request = ++s_active_requests == 1 ? c->req_id : NULL;
    sync_active_requests_locked();
    start_heap_window_locked(c);
    finish_handle_event_locked(&frame, SLIME_EV_REQUEST_START, c->req_id);
    return 1;
}

/* Parse only complete messages. Keep partial bytes on the socket even
 * when the previous response finishes between two receive callbacks. */
static void consume_requests_locked(rec_conn_t *head, uint64_t ns) {
    rec_conn_t *last = head;
    while (last->next) last = last->next;
    size_t pos = 0;
    while (pos < head->rx_len) {
        const uint8_t *rx = head->rx + pos;
        size_t left = head->rx_len - pos;
        if (last->req_emitted) head->overlapping_tail = 1;
        const uint8_t *hend = find_hdr_end(rx, left);
        if (!hend) break;
        size_t hlen = (size_t)(hend - rx);
        int exact;
        size_t clen = (size_t)parse_content_length(rx, hlen, 0, &exact);
        if (clen > left - hlen) {
            if (!exact) http_gap_locked("ambiguous_request_framing");
            break;
        }

        rec_conn_t *c = head;
        if (last->req_emitted) {
            size_t i = 0;
            while (i < SLIME_REC_MAX_PENDING && s_pending[i].used) i++;
            if (i == SLIME_REC_MAX_PENDING) {
                http_gap_locked("http_pipeline_limit_exceeded");
                head->reusable = head->overlapping_tail = 0;
                return;
            }
            c = &s_pending[i];
            *c = (rec_conn_t){.handle = head->handle, .used = 1};
        }
        if (!record_request_locked(head, c, rx, hlen, clen, exact, ns)) {
            c->used = 0;
            http_gap_locked("unsupported_http_overlap");
            head->reusable = head->overlapping_tail = 0;
            return;
        }
        if (c != head) {
            head->pipelined = c->pipelined = 1;
            last->next = c;
        }
        last = c;
        head->overlapping_tail = 0;
        pos += hlen + clen;
        if (!exact) return;
    }
    head->rx_len -= pos;
    if (pos && head->rx_len) memmove(head->rx, head->rx + pos, head->rx_len);
}

static void enc_net_read(uint64_t handle, const uint8_t *buf, size_t n, uint64_t ns) {
    if (!s_rec_enabled) return;
    rec_conn_t *c = find_or_alloc_conn_locked(handle, n > 0u);
    if (n == 0u) {
        if (c && c->next) http_gap_locked("ambiguous_pipeline_disconnect");
        if (c && c->req_emitted && !c->resp_emitted && !c->peer_eof) {
            c->peer_eof = 1;
            if (recording_full()) { drop_unbuilt_frame_locked(); return; }
            json_buf frame = {0};
            begin_event(&frame, SLIME_EV_CLIENT_DISCONNECT, "ClientDisconnect", handle, 1, ns);
            json_text(&frame, "{\"reason\":\"peer_write_eof\"}");
            finish_handle_event_locked(&frame, SLIME_EV_CLIENT_DISCONNECT, c->req_id);
        }
        return;
    }
    if (!c || (c->req_emitted && !c->reusable)) {
        http_gap_locked(c ? "unsupported_http_overlap" : "connection_limit_exceeded");
        return;
    }
    if (c->resp_emitted) next_request_locked(c);
    size_t hlen = whole_http_header(c, buf, n, 0);
    if (hlen) {
        record_request_locked(c, c, buf, hlen, n - hlen, 1, ns);
        return;
    }
    conn_append_buf_locked(&c->rx, &c->rx_len, &c->rx_cap, &c->rx_overflow, buf, n);
    if (c->rx_overflow) {
        c->req_emitted = 1;
        c->reusable = 0;
        s_rec_complete = 0;
        atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
        strncpy(s_incomplete_reason, "http_rx_limit_exceeded", sizeof(s_incomplete_reason) - 1u);
        if (recording_full()) { drop_unbuilt_frame_locked(); return; }
        json_buf frame = {0};
        begin_event(&frame, SLIME_EV_RECORD_GAP, "RecordGap", handle, 1, ns);
        json_text(&frame, "{\"gap_kind\":\"http_rx_limit_exceeded\",\"required_field\":\"body\"}");
        finish_handle_event_locked(&frame, SLIME_EV_RECORD_GAP, "");
        return;
    }
    consume_requests_locked(c, ns);
}

void slime_runtime_record_net_read(uint64_t handle, const uint8_t *buf, size_t n) {
    if (!buf || !atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    if (rec_full_quiesced()) { if (n > 0u) drop_unbuilt_frame_fast(); return; }
    size_t copy_n = n > (SLIME_REC_HTTP_CAP + 1u) ? (SLIME_REC_HTTP_CAP + 1u) : n;
    rec_enqueue(REC_OP_NET_READ, 0u, 0u, handle, mono_ns(), NULL, copy_n ? buf : NULL, copy_n, NULL, 0u);
}

static void record_response_locked(rec_conn_t *c, const uint8_t *tx,
                                   size_t hlen, size_t clen, int exact,
                                   const json_buf *pre_body, rec_notes_t *pre_notes, uint64_t ns) {
    uint64_t handle = c->handle;
    int status = 0;
    const uint8_t *sp = memchr(tx, ' ', hlen);
    if (sp && hlen - (size_t)(sp - tx) >= 5 && isdigit(sp[1]) && isdigit(sp[2])
        && isdigit(sp[3]) && (sp[4] == ' ' || sp[4] == '\r')) {
        status = 100 * (sp[1] - '0') + 10 * (sp[2] - '0') + (sp[3] - '0');
    }
    int full = recording_full();
    /* Snapshot and retire the heap window in one tiny s_heap_mu hold so
     * worker threads never stall during response JSON serialization. */
#ifdef SLIME_RECORD_HEAP
    heap_snap_t snap = {0};
    if (c->active) {
        pthread_mutex_lock(&s_heap_mu);
        if (!full && exact && status >= 200 && status <= 599) {
            snap = conn_heap_snap_locked(c);
            save_retired_snap_locked(c, &snap);
        }
        retire_window_locked(c);
        pthread_mutex_unlock(&s_heap_mu);
    }
#endif
    json_buf frame = {0};
    if (full) {
        drop_unbuilt_frame_locked();
    } else {
        begin_event(&frame, SLIME_EV_RESPONSE_SENT, "ResponseSent", handle, 1, ns);
        json_buf *mem = &frame;
        json_text(mem, "{\"status\":");
        json_int(mem, status);
        json_text(mem, ",\"body\":");
        int hide = c->private_target || denies_field("path");
        if (pre_body && !hide) {
            if (pre_notes) notes_commit_locked(pre_notes);
            json_bytes(mem, pre_body->data, pre_body->len);
        } else {
            write_redacted_body_locked(mem, tx + hlen, clen, hide);
        }
#ifdef SLIME_RECORD_HEAP
        if (exact && status >= 200 && status <= 599)
            write_heap_snap(mem, &snap);
#endif
        json_char(mem, '}');
    }
    c->resp_emitted = 1;
    if (!exact || status < 200 || status > 599 || !c->req_emitted) {
        c->reusable = 0;
        http_gap_locked("ambiguous_response_framing");
    }
    if (c->active) {
        c->active = 0;
        --s_active_requests;
        sync_active_requests_locked();
        if (s_sole_request == c->req_id) s_sole_request = NULL;
    }
    if (!full) finish_handle_event_locked(&frame, SLIME_EV_RESPONSE_SENT, c->req_id);
}

/* Advance after a final response, repairing the dense heap-window index
 * after moving the pending exchange. DB ownership stays ambiguous until
 * all overlapping requests have retired. */
static void advance_response_locked(rec_conn_t *head) {
    rec_conn_t *next = head->next;
#ifdef SLIME_RECORD_HEAP
    pthread_mutex_lock(&s_heap_mu);
#endif
    next->rx = head->rx;
    next->rx_cap = head->rx_cap;
    next->rx_len = head->rx_len;
    next->overlapping_tail = head->overlapping_tail;
    next->tx = head->tx;
    next->tx_cap = head->tx_cap;
    next->tx_len = head->tx_len;
    *head = *next;
    *next = (rec_conn_t){0};
#ifdef SLIME_RECORD_HEAP
    if (head->heap_index) s_heap_windows[head->heap_index - 1] = head;
    pthread_mutex_unlock(&s_heap_mu);
#endif
}

static void consume_responses_locked(rec_conn_t *head, uint64_t ns) {
    size_t pos = 0;
    while (pos < head->tx_len) {
        const uint8_t *tx = head->tx + pos;
        size_t left = head->tx_len - pos;
        const uint8_t *hend = find_hdr_end(tx, left);
        if (!hend) break;
        size_t hlen = (size_t)(hend - tx);
        int exact;
        size_t clen = (size_t)parse_content_length(tx, hlen, 1, &exact);
        if (clen > left - hlen) {
            if (!exact) http_gap_locked("ambiguous_response_framing");
            break;
        }
        pos += hlen + clen;
        if (!head->next && pos < head->tx_len) exact = 0;
        if (head->pipelined && (hlen < 9 || memcmp(tx, "HTTP/1.1 ", 9))) exact = 0;
        record_response_locked(head, tx, hlen, clen, exact, NULL, NULL, ns);
        if (!head->reusable || !head->next) break;
        advance_response_locked(head);
    }
    head->tx_len -= pos;
    if (pos && head->tx_len) memmove(head->tx, head->tx + pos, head->tx_len);
}

static void enc_net_write(uint64_t handle, const uint8_t *buf, size_t n, uint64_t ns) {
    if (!s_rec_enabled) return;
    rec_conn_t *c = find_or_alloc_conn_locked(handle, 1);
    if (!c || c->resp_emitted) {
        http_gap_locked(c ? "unsupported_response_overlap" : "connection_limit_exceeded");
        return;
    }
    size_t hlen = whole_http_header(c, buf, n, 1);
    if (hlen) {
        record_response_locked(c, buf, hlen, n - hlen, 1, NULL, NULL, ns);
        return;
    }
    conn_append_buf_locked(&c->tx, &c->tx_len, &c->tx_cap, &c->tx_overflow, buf, n);
    if (c->tx_overflow) {
        c->resp_emitted = 1;
        c->reusable = 0;
        end_request_locked(c);
        s_rec_complete = 0;
        atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
        strncpy(s_incomplete_reason, "http_tx_limit_exceeded", sizeof(s_incomplete_reason) - 1u);
        return;
    }
    consume_responses_locked(c, ns);
}

void slime_runtime_record_net_write(uint64_t handle, const uint8_t *buf, size_t n) {
    if (n == 0u || !buf || !atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    if (rec_full_quiesced()) { drop_unbuilt_frame_fast(); return; }
    size_t copy_n = n > (SLIME_REC_HTTP_CAP + 1u) ? (SLIME_REC_HTTP_CAP + 1u) : n;
    rec_enqueue(REC_OP_NET_WRITE, 0u, 0u, handle, mono_ns(), NULL, buf, copy_n, NULL, 0u);
}

static void enc_net_close(uint64_t handle, uint64_t ns) {
    if (!s_rec_enabled) return;
    rec_conn_t *c = find_or_alloc_conn_locked(handle, 0);
    const char *rid = c ? c->req_id : "";
    if (c && (c->overlapping_tail || (c->pipelined && c->active)))
        http_gap_locked("incomplete_http_pipeline");
    if (c && c->req_emitted && !c->resp_emitted) {
        if (recording_full()) drop_unbuilt_frame_locked();
        else {
            json_buf frame = {0};
            begin_event(&frame, SLIME_EV_CLIENT_DISCONNECT, "ClientDisconnect", handle, 1, ns);
            json_text(&frame, "{\"reason\":\"close_before_response\"}");
            finish_handle_event_locked(&frame, SLIME_EV_CLIENT_DISCONNECT, rid);
        }
    }
    if (recording_full()) drop_unbuilt_frame_locked();
    else {
        json_buf frame = {0};
        begin_event(&frame, SLIME_EV_HANDLE_CLOSE, "HandleClose", handle, 1, ns);
        json_text(&frame, "{\"handle_kind\":\"NetConn\"}");
        finish_handle_event_locked(&frame, SLIME_EV_HANDLE_CLOSE, rid);
    }
    if (c) {
        end_request_locked(c);
        while (c->next) {
            rec_conn_t *next = c->next;
            c->next = next->next;
            end_request_locked(next);
            *next = (rec_conn_t){0};
        }
        free(c->rx);
        free(c->tx);
        memset(c, 0, sizeof(*c));
    }
}

void slime_runtime_record_net_close(uint64_t handle) {
    if (!atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    if (rec_full_quiesced()) { drop_unbuilt_frame_fast(); return; }
    rec_enqueue(REC_OP_NET_CLOSE, 0u, 0u, handle, mono_ns(), NULL, NULL, 0u, NULL, 0u);
}

#ifdef SLIME_CAP_DB_ACTIVE
static const char *outcome_name(uint8_t o) {
    switch (o) {
        case SLIME_DB_OUTCOME_COMMITTED: return "committed";
        case SLIME_DB_OUTCOME_ROLLED_BACK: return "rolled_back";
        case SLIME_DB_OUTCOME_UNCERTAIN: return "uncertain";
        default: return "none";
    }
}

/* Generated code sets this only across one synchronous DB entry point.
 * Both names point into constant storage in the candidate executable. */
typedef struct { const char *file, *func; uint32_t line, col; } db_site_t;
static _Thread_local db_site_t s_db_site;

void slime_runtime_db_site(const char *file, const char *func, uint32_t line, uint32_t col) {
    s_db_site = (db_site_t){file, func, line, col};
}

static void write_db_site_val(json_buf *mem, db_site_t site) {
    if (!site.file || !site.func || !site.line || !site.col ||
        denied_label_locked(site.file, strlen(site.file)) ||
        denied_label_locked(site.func, strlen(site.func))) {
        json_text(mem, "null");
        return;
    }
    json_text(mem, "{\"line\":");
    json_uint(mem, site.line);
    json_text(mem, ",\"col\":");
    json_uint(mem, site.col);
    json_text(mem, ",\"file\":");
    json_escape_append(mem, site.file, strlen(site.file));
    json_text(mem, ",\"func\":");
    json_escape_append(mem, site.func, strlen(site.func));
    json_char(mem, '}');
}

static void enc_store_event(const rec_ev_hdr_t *h, const rec_store_meta_t *meta,
                            const uint8_t *payload, const char *detail) {
    if (!s_rec_enabled) return;
    if (recording_full()) {
        drop_unbuilt_frame_locked();
        return;
    }
    uint8_t outcome = h->flags & 0x0fu;
    int incomplete = (h->flags >> 4) & 1;
    uint16_t event_kind = h->event_kind;
    uint64_t handle = meta->stmt ? meta->stmt : (meta->tx ? meta->tx : meta->conn);
    const char *kname = (event_kind == SLIME_EV_TX_PRESTATE) ? "TxPrestate"
        : (event_kind == SLIME_EV_TX_COMMIT_INTENT) ? "TxCommitIntent"
        : (event_kind == SLIME_EV_TX_OUTCOME) ? "TxOutcome"
        : (event_kind == SLIME_EV_HANDLE_OPEN) ? "HandleOpen"
        : (event_kind == SLIME_EV_HANDLE_CLOSE) ? "HandleClose"
        : (event_kind == SLIME_EV_RECORD_GAP) ? "RecordGap"
        : "CapCall";
    const char *safe_detail = detail ? detail : "";
    size_t dlen = h->len2;
    if (denied_label_locked(safe_detail, dlen)) {
        record_redacted_field_locked("detail", 6u);
        safe_detail = "<REDACTED>";
        dlen = strlen(safe_detail);
    }
    if (event_kind == SLIME_EV_RECORD_GAP || incomplete) {
        s_rec_complete = 0;
        atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
        if (!detail) strcpy(s_incomplete_reason, "store_record_gap");
        else snprintf(s_incomplete_reason, sizeof(s_incomplete_reason), "%.*s",
                      (int)(dlen < 127u ? dlen : 127u), safe_detail);
    }
    json_buf frame = {0}, *mem = &frame;
    begin_event(mem, event_kind, kname, handle, handle != 0, h->ns);
    json_char(mem, '{');
    if (event_kind == SLIME_EV_HANDLE_OPEN || event_kind == SLIME_EV_HANDLE_CLOSE) {
        const char *resource = meta->stmt ? "DbStmt" : (meta->tx ? "DbTx" : "DbConn");
        json_text(mem, "\"handle_kind\":\"");
        json_text(mem, resource);
        json_text(mem, "\",");
    }
    if (event_kind == SLIME_EV_TX_PRESTATE) {
        write_prestate_payload_json(mem, payload, h->len1, safe_detail, NULL);
    } else if (event_kind == SLIME_EV_RECORD_GAP) {
        json_text(mem, "\"gap_kind\":");
        json_escape_append(mem, safe_detail, dlen);
        json_text(mem, ",\"required_field\":\"\"");
    } else {
        json_text(mem, "\"changes\":");
        json_uint(mem, meta->changes);
        json_text(mem, ",\"db_err\":");
        json_int(mem, meta->db_err);
        json_text(mem, ",\"detail\":");
        json_escape_append(mem, safe_detail, dlen);
        json_text(mem, ",\"incomplete\":");
        json_text(mem, incomplete ? "true" : "false");
        json_text(mem, ",\"outcome\":\"");
        json_text(mem, outcome_name(outcome));
        json_text(mem, "\",\"schema_version\":");
        json_uint(mem, meta->schema_version);
        json_text(mem, ",\"sqlite_ext_err\":");
        json_int(mem, meta->sqlite_ext_err);
        json_text(mem, ",\"stmt\":");
        json_uint(mem, meta->stmt);
        json_text(mem, ",\"tx\":");
        json_uint(mem, meta->tx);
        json_text(mem, ",\"user_version\":");
        json_uint(mem, meta->user_version);
        if (event_kind == SLIME_EV_TX_COMMIT_INTENT && (payload || h->len1)) {
            write_slmb_tables_json(mem, payload, h->len1, NULL);
        }
    }
    if (s_active_requests && !s_sole_request)
        json_text(mem, ",\"request_scope\":\"overlap\"");
    json_text(mem, "},\"request_id\":");
    const char *rid = !s_active_requests ? "native" : (s_sole_request ? s_sole_request : "");
    json_escape_append(mem, rid, strlen(rid));
    json_text(mem, ",\"seq\":");
    json_uint(mem, s_rec_seq);
    json_text(mem, ",\"span\":");
    write_db_site_val(mem, (db_site_t){meta->file, meta->func, meta->line, meta->col});
    json_text(mem, ",\"task_id\":0}");
    if (finish_event_locked(mem)) push_frame_locked(event_kind, mem);
}

static void on_store_event(void *ctx, const slime_store_record_event_t *ev) {
    (void)ctx;
    if (!ev || !atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    if (ev->db_err != 0 || ev->incomplete || ev->outcome == SLIME_DB_OUTCOME_UNCERTAIN
        || ev->event_kind == SLIME_EV_RECORD_GAP) {
        atomic_store_explicit(&s_rec_failed, 1, memory_order_relaxed);
    }
    if (atomic_load_explicit(&s_frame_full, memory_order_acquire)) {
        drop_unbuilt_frame_fast();
        return;
    }
    const db_site_t site = s_db_site;
    rec_store_meta_t meta = {
        .conn = ev->conn, .tx = ev->tx, .stmt = ev->stmt, .changes = ev->changes,
        .schema_version = ev->schema_version, .user_version = ev->user_version,
        .db_err = ev->db_err, .sqlite_ext_err = ev->sqlite_ext_err,
        .line = site.line, .col = site.col, .file = site.file, .func = site.func,
    };
    size_t plen = (ev->payload && ev->payload_len) ? ev->payload_len : 0u;
    size_t dlen = ev->detail ? strlen(ev->detail) : 0u;
    uint8_t flags = (uint8_t)((ev->outcome & 0x0fu) | (ev->incomplete ? 0x10u : 0u));
    rec_enqueue(REC_OP_STORE, flags, ev->event_kind, 0u, mono_ns(),
                &meta, plen ? ev->payload : NULL, plen, dlen ? ev->detail : NULL, dlen);
}

static bool record_public_column(const char *name) {
    pthread_mutex_lock(&s_pub_mu);
    bool allowed = !s_pub_active || !denied_label_cache(s_public_labels_cold, name, strlen(name));
    pthread_mutex_unlock(&s_pub_mu);
    return allowed;
}

static void enc_attach_db(uint64_t conn, int ok, uint64_t ns) {
    if (!s_rec_enabled) return;
    if (ok) {
        if (recording_full()) { drop_unbuilt_frame_locked(); return; }
        json_buf frame = {0};
        begin_event(&frame, SLIME_EV_HANDLE_OPEN, "HandleOpen", conn, 1, ns);
        json_text(&frame, "{\"handle_kind\":\"DbConn\"}");
        finish_handle_event_locked(&frame, SLIME_EV_HANDLE_OPEN, "native");
    } else {
        s_rec_complete = 0;
        atomic_fetch_add_explicit(&s_rec_dropped_events, 1u, memory_order_relaxed);
    }
}

void slime_runtime_record_attach_db(uint64_t conn) {
    if (!atomic_load_explicit(&slime_record_enabled, memory_order_acquire)) return;
    /* The connection was opened before we could install its callback. */
    int rc = slime_store_v1_set_native_recorder(conn, on_store_event, NULL, 1024u * 1024u,
                                                recording_full, record_public_column);
    rec_enqueue(REC_OP_ATTACH_DB, (uint8_t)(rc == SLIME_DB_OK), 0u, conn, mono_ns(), NULL, NULL, 0u, NULL, 0u);
}
#endif
