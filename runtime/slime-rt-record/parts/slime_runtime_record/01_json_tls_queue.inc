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
#include <signal.h>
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
#if defined(__unix__) || defined(__APPLE__)
#include <sys/mman.h>
#endif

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
    if (b->borrowed) { memcpy(data, b->data, b->len); b->borrowed = 0; }
    b->data = data; b->cap = cap; return 1;
}

static inline int json_reserve(json_buf *b, size_t n) {
    if (b->failed) return 0;
    /* len <= cap, including the zero-initialized builder. Reserve the NUL. */
    if (n < b->cap - b->len) return 1;
    return json_grow(b, n);
}

static void json_bytes(json_buf *b, const char *s, size_t n) { if (n && json_reserve(b, n)) { memcpy(b->data + b->len, s, n); b->len += n; } }
static void json_text(json_buf *b, const char *s) { json_bytes(b, s, strlen(s)); }
static void json_char(json_buf *b, char c) { if (json_reserve(b, 1)) b->data[b->len++] = c; }

static void json_uint(json_buf *b, uint64_t x) {
    char digits[20], *end = digits + sizeof(digits), *p = end;
    static const char pairs[] =
        "0001020304050607080910111213141516171819"
        "2021222324252627282930313233343536373839"
        "4041424344454647484950515253545556575859"
        "6061626364656667686970717273747576777879"
        "8081828384858687888990919293949596979899";
    if (x < 10) { json_char(b, (char)('0' + x)); return; }
    while (x >= 100) { p -= 2; memcpy(p, pairs + 2 * (x % 100), 2); x /= 100; }
    if (x < 10) *--p = (char)('0' + x);
    else { p -= 2; memcpy(p, pairs + 2 * x, 2); }
    json_bytes(b, p, (size_t)(end - p));
}

static void json_int(json_buf *b, int64_t x) { if (x < 0) json_char(b, '-'); json_uint(b, x < 0 ? 0u - (uint64_t)x : (uint64_t)x); }
static void json_kv_u(json_buf *b, const char *k, uint64_t v) { json_text(b, k); json_uint(b, v); }
static void json_kv_i(json_buf *b, const char *k, int64_t v) { json_text(b, k); json_int(b, v); }
static void json_format(json_buf *b, const char *format, ...) __attribute__((format(printf, 2, 3)));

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
    if (!json_reserve(b, 0)) { if (!b->borrowed) free(b->data); return NULL; }
    b->data[b->len] = '\0'; return b->data;
}
static uint64_t fnv1a64_update(uint64_t h, const uint8_t *data, size_t len) {
    for (size_t i = 0; i < len; i++) { h ^= (uint64_t)data[i]; h *= 0x00000100000001b3ULL; }
    return h;
}

static uint64_t fnv1a64(const uint8_t *data, size_t len) { return fnv1a64_update(0xcbf29ce484222325ULL, data, len); }

static uint64_t rd_u64_le(const uint8_t *p) { uint64_t v = 0u; for (int i = 0; i < 8; i++) v |= ((uint64_t)p[i] << (i * 8)); return v; }
static uint16_t rd_u16_le(const uint8_t *p) { return (uint16_t)p[0] | ((uint16_t)p[1] << 8); }
static uint32_t rd_u32_le(const uint8_t *p) { return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24); }
static void put_u16_le(uint8_t *p, uint16_t v) { p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8); }
static void put_u32_le(uint8_t *p, uint32_t v) { for (int i = 0; i < 4; i++) p[i] = (uint8_t)(v >> (i * 8)); }
static void put_u64_le(uint8_t *p, uint64_t v) { for (int i = 0; i < 8; i++) p[i] = (uint8_t)(v >> (i * 8)); }
static uint64_t mono_ns(void) { struct timespec ts; return clock_gettime(CLOCK_MONOTONIC, &ts) ? 0u : (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec; }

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
    REC_OP_HEAP_MARK = 12u,
    REC_OP_FREE_GEN = 13u,
    REC_OP_HEAP_PIN = 14u,
};

typedef struct {
    uint64_t hi, lo;
} rec_u128_t;

#ifdef SLIME_RECORD_HEAP
static inline rec_u128_t u128_add(rec_u128_t a, uint64_t b) { uint64_t lo = a.lo + b; return (rec_u128_t){a.hi + (lo < a.lo), lo}; }
static inline rec_u128_t u128_add128(rec_u128_t a, rec_u128_t b) { uint64_t lo = a.lo + b.lo; return (rec_u128_t){a.hi + b.hi + (lo < a.lo), lo}; }
static inline int u128_delta_u64(rec_u128_t now, rec_u128_t start, uint64_t *out) {
    if (now.hi - start.hi - (now.lo < start.lo) != 0u) return 0;
    *out = now.lo - start.lo; return 1;
}
static inline size_t rec_ptr_hash(uint64_t ptr) { uint64_t k = ptr >> 3; return (size_t)(k ^ (k >> 16) ^ (k >> 32)); }
#endif

#define REC_TLS_LIVE_CAP 256u
#define REC_TLS_LIVE_MAX 128u
#define REC_TLS_FREE_CAP 256u
#define REC_TLS_DROP_BATCH 64u

typedef struct { uint64_t peak_over_entry, transient_allocs, transient_bytes_hi, transient_bytes_lo; } rec_heap_summary_t;
typedef struct { uint64_t ptr, bytes; } rec_live_slot_t;
typedef struct { uint64_t peak, live, allocs, bytes_hi, bytes_lo, cnt; } rec_heap_mark_t;
typedef struct { uint64_t bytes, cnt; } rec_free_gen_t;
typedef struct { uint64_t ptr, bytes, gen; } rec_pin_slot_t;

typedef struct rec_slab {
    struct rec_slab *next;
    size_t used;
    size_t cap;
    int oversized;
    _Alignas(8) uint8_t data[];
} rec_slab_t;

/* Per-thread live-set cancels same-thread alloc+free pairs before libc free()
 * can hand the address to another thread. Missed frees batch in free_q[] and
 * flush REC_OP_FREE/REC_OP_FREE_GEN strictly before calling libc free() outside s_q_mu. */
typedef struct {
    uint64_t epoch, drop_ev, drop_by, local_live, local_peak, transient_allocs;
    size_t raw_used, last_fg_off;
    uint64_t last_fg_gen, last_fg_bytes, last_fg_cnt;
    rec_slab_t *raw;
    uint32_t live_n, cur_cnt;
    rec_u128_t transient_bytes;
#ifdef SLIME_RECORD_HEAP
    uint64_t tid, sync_gen;
    uint32_t free_n;
    void *free_q[REC_TLS_FREE_CAP];
#endif
    uint64_t live_mask[4]; /* 256-bit occupancy mask for live[] */
    rec_pin_slot_t live[REC_TLS_LIVE_CAP];
} rec_tls_t;

static inline int rec_tls_has_heap(const rec_tls_t *t) {
    return t && (t->live_n != 0u || t->transient_allocs != 0u || t->local_peak != 0u);
}
static inline int rec_tls_has_free_q(const rec_tls_t *t) {
#ifdef SLIME_RECORD_HEAP
    return t && t->free_n != 0u;
#else
    (void)t; return 0;
#endif
}
static inline int rec_tls_has_any(const rec_tls_t *t) {
    return t && (t->raw_used != 0u || rec_tls_has_heap(t) || rec_tls_has_free_q(t));
}
static inline void rec_flush_drops_tls(rec_tls_t *t) {
    if (!t || (!t->drop_ev && !t->drop_by)) return;
    atomic_fetch_add_explicit(&s_rec_dropped_events, t->drop_ev, memory_order_relaxed);
    atomic_fetch_add_explicit(&s_rec_dropped_bytes, t->drop_by, memory_order_relaxed);
    t->drop_ev = t->drop_by = 0u;
}
static inline void rec_release_ptrs(void **ptrs, uint32_t n) {
    for (uint32_t i = 0u; i < n; i++) free(ptrs[i]);
}
static void rec_tls_reset_heap(rec_tls_t *t) {
    for (size_t wi = 0u; t->live_n && wi < 4u; wi++) {
        for (uint64_t w = t->live_mask[wi]; w; w &= w - 1u)
            t->live[(wi << 6) | (unsigned)__builtin_ctzll(w)].ptr = 0u;
        t->live_mask[wi] = 0u;
    }
    t->live_n = t->cur_cnt = 0u;
    t->local_live = t->local_peak = t->transient_allocs = 0u;
    t->transient_bytes = (rec_u128_t){0u, 0u};
    t->last_fg_off = SIZE_MAX;
#ifdef SLIME_RECORD_HEAP
    t->sync_gen++;
#endif
}

#ifdef SLIME_RECORD_HEAP
static _Atomic uint64_t s_q_next_tid = 0u;
static inline size_t rec_pack_live_split(rec_tls_t *t, rec_live_slot_t *batch, rec_pin_slot_t *pin, size_t *out_pin) {
    size_t bn = 0u, pn = 0u;
    for (size_t wi = 0u; t->live_n && wi < 4u; wi++) {
        for (uint64_t w = t->live_mask[wi]; w; w &= w - 1u) {
            size_t idx = (wi << 6) | (unsigned)__builtin_ctzll(w);
            if (t->live[idx].gen == t->sync_gen) batch[bn++] = (rec_live_slot_t){t->live[idx].ptr, t->live[idx].bytes};
            else pin[pn++] = t->live[idx];
            t->live[idx].ptr = 0u;
        }
        t->live_mask[wi] = 0u;
    }
    t->live_n = 0u;
    *out_pin = pn;
    return bn;
}
#endif

typedef struct {
    uint8_t op, flags;
    uint16_t event_kind;
    uint32_t len1, len2, pad;
    uint64_t handle, ns;
} rec_ev_hdr_t;
static inline void rec_clear_last_fg(rec_tls_t *t) {
    if (t->last_fg_off == SIZE_MAX) return;
    if (t->raw) {
        rec_free_gen_t fg = {t->last_fg_bytes, t->last_fg_cnt};
        memcpy(t->raw->data + t->last_fg_off + sizeof(rec_ev_hdr_t), &fg, sizeof(fg));
    }
    t->last_fg_off = SIZE_MAX;
}

typedef struct { uint64_t conn, tx, stmt, changes, schema_version, user_version; int32_t db_err, sqlite_ext_err; uint32_t line, col; const char *file, *func; } rec_store_meta_t;
static pthread_mutex_t s_q_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t s_q_not_empty = PTHREAD_COND_INITIALIZER, s_q_not_full = PTHREAD_COND_INITIALIZER, s_q_flush_cv = PTHREAD_COND_INITIALIZER;
static rec_slab_t *s_q_free = NULL, *s_q_cur = NULL, *s_q_head = NULL, *s_q_tail = NULL;
static size_t s_q_max_slabs = REC_SLAB_MAX_CAP, s_q_alloc_slabs = 0u, s_q_queued_bytes = 0u, s_q_watermark_bytes = 8u * 1024u * 1024u;
static int s_q_woken = 0, s_q_active = 0, s_q_stop = 0, s_enc_running = 0;
static uint64_t s_q_flush_req = 0u, s_q_flush_done = 0u;
static _Atomic uint64_t s_q_epoch = 0u;
static pthread_t s_enc_thread;
static pthread_once_t s_atexit_once = PTHREAD_ONCE_INIT;
static _Thread_local rec_tls_t *s_tls_ptr = NULL;

static inline rec_slab_t *rec_tls_alloc_slab(void) {
    rec_slab_t *s = (rec_slab_t *)malloc(sizeof(rec_slab_t) + REC_TLS_RAW_BYTES);
    if (s) { s->next = NULL; s->used = 0u; s->cap = REC_TLS_RAW_BYTES; s->oversized = 0; }
    return s;
}
static void rec_flush_tls_locked(rec_tls_t *t, void **out_free, uint32_t *out_free_n, int flush_heap);
static int rec_stage_heap_in_tls_extra(rec_tls_t *t, size_t extra);
static int rec_stage_heap_mark_extra(rec_tls_t *t, size_t extra);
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
        rec_flush_tls_locked(t, to_free, &free_n, 1);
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
    t->last_fg_off = SIZE_MAX;
#ifdef SLIME_RECORD_HEAP
    t->tid = atomic_fetch_add_explicit(&s_q_next_tid, 1u, memory_order_relaxed) + 1u;
#endif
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
static int s_rec_tier = 0, s_mm_backp = -1; /* tier: 0=complete, 1=flight_history, 2=counters; backp: -1=default, 0=stop, 1=drop_oldest, 2=sample */
static size_t s_ring_bytes = 0u;
static size_t s_sample_every = 1u;
static int s_compress_content = 1;
static uint64_t s_ring_ev_seen = 0u;
static char s_out_path[1024];
static char s_incomplete_reason[128];

static void mark_incomplete_locked(const char *reason, int force) {
    if (s_rec_complete || !s_incomplete_reason[0] || force)
        snprintf(s_incomplete_reason, sizeof(s_incomplete_reason), "%s", reason);
    s_rec_complete = 0;
}

static inline void add_drops(uint64_t ev, uint64_t by) {
    if (ev) atomic_fetch_add_explicit(&s_rec_dropped_events, ev, memory_order_relaxed);
    if (by) atomic_fetch_add_explicit(&s_rec_dropped_bytes, by, memory_order_relaxed);
}

static void saturate_frames_locked(const char *reason) {
    atomic_store_explicit(&s_frame_full, 1, memory_order_release);
    atomic_store_explicit(&slime_record_events_active, 0, memory_order_release);
    atomic_store_explicit(&slime_record_heap_active, 0, memory_order_release);
    mark_incomplete_locked(reason, 1);
}
