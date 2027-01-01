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

#ifdef SLIME_RECORD_HEAP
typedef struct {
    int has_copy, has_heap;
    uint64_t copy_ops, copy_bytes;
    uint64_t count, bytes, peak, start, live_end, new_peak, new_live;
} heap_snap_t;
#endif

typedef struct { uint8_t *data; size_t len, cap; int overflow; } http_buffer;
typedef struct { uint8_t header[10], have, failed, fragmented; uint64_t payload, remaining; } ws_cursor;

typedef struct rec_conn {
    struct rec_conn *next;
    int pipeline_ok, pipelined, overlapping_tail;
    int used;
    uint64_t handle;
    http_buffer rx, tx;
    int req_emitted, active, reusable, private_target, peer_eof;
    int resp_emitted, ws_upgraded;
    ws_cursor ws[2];
    char req_id[128];
#ifdef SLIME_RECORD_HEAP
    size_t heap_index; /* One-based. Zero means outside a measured interval. */
    uint64_t heap_start;
    uint64_t heap_count_start, copy_ops_start_hi, copy_ops_start_lo;
    uint64_t heap_bytes_start_hi, heap_bytes_start_lo;
    uint64_t copy_bytes_start_hi, copy_bytes_start_lo;
    int heap_overflow;
    int has_retired_snap;
    heap_snap_t retired_snap;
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

typedef struct { uint64_t tid, gen, epoch, cnt; } heap_gen_t;
static heap_gen_t *s_gen_map;
static size_t s_gen_len, s_gen_cap;

static void heap_clear_locked(void) {
    free(s_heap_tab); s_heap_tab = NULL; s_heap_cap = s_heap_used = 0u;
    free(s_gen_map); s_gen_map = NULL; s_gen_len = s_gen_cap = 0u;
}
static int gen_map_add(uint64_t tid, uint64_t gen, uint64_t epoch, uint64_t cnt) {
    for (size_t i = 0u; i < s_gen_len; i++) {
        if (s_gen_map[i].tid == tid && s_gen_map[i].gen == gen) {
            if (s_gen_map[i].epoch != epoch) return 0;
            s_gen_map[i].cnt += cnt; return 1;
        }
    }
    if (s_gen_len == s_gen_cap) {
        size_t nc = s_gen_cap ? s_gen_cap * 2u : 16u;
        heap_gen_t *nm = (heap_gen_t *)realloc(s_gen_map, nc * sizeof(*nm));
        if (!nm) return 0;
        s_gen_map = nm; s_gen_cap = nc;
    }
    s_gen_map[s_gen_len++] = (heap_gen_t){tid, gen, epoch, cnt};
    return 1;
}
static uint64_t gen_map_take(uint64_t tid, uint64_t gen, uint64_t cnt) {
    for (size_t i = 0u; i < s_gen_len; i++) {
        if (s_gen_map[i].tid != tid || s_gen_map[i].gen != gen) continue;
        if (s_gen_map[i].cnt < cnt) return UINT64_MAX;
        uint64_t ep = s_gen_map[i].epoch;
        if ((s_gen_map[i].cnt -= cnt) == 0u) s_gen_map[i] = s_gen_map[--s_gen_len];
        return ep;
    }
    return UINT64_MAX;
}

static void enc_heap_invalidate_locked(void) {
    s_heap_invalid = 1;
    sync_heap_active_locked(s_rec_enabled, recording_full(), 1);
    heap_clear_locked();
}

static void heap_update_windows_locked(uint64_t delta, uint64_t live_or_peak, uint64_t add_live) {
    for (size_t k = s_window_count; k > 0u; --k) {
        heap_win_t *w = &s_win_state[k - 1u];
        if (delta > UINT64_MAX - w->new_live) {
            s_heap_windows[k - 1u]->heap_overflow = 1;
            retire_window_locked(s_heap_windows[k - 1u]);
            continue;
        }
        uint64_t cur = add_live ? (w->new_live += delta) : (w->new_live + delta);
        if (w->new_peak < cur) w->new_peak = cur;
        if (w->peak < live_or_peak) w->peak = live_or_peak;
    }
}

static void enc_insert_slot(const void *ptr, uint64_t bytes, uint64_t birth_epoch) {
    if (!ptr) { enc_heap_invalidate_locked(); return; }
    if (!s_heap_tab || (s_heap_used + 1u) * 2u > s_heap_cap) {
        if (!heap_grow_locked()) { enc_heap_invalidate_locked(); return; }
    }
    size_t mask = s_heap_cap - 1u, i = heap_hash(ptr) & mask;
    while (s_heap_tab[i].ptr) {
        if (s_heap_tab[i].ptr == ptr) { enc_heap_invalidate_locked(); return; }
        i = (i + 1u) & mask;
    }
    s_heap_tab[i] = (heap_slot_t){ptr, bytes, birth_epoch};
    s_heap_used++;
}
static void enc_heap_apply_delta(uint64_t peak, uint64_t live, uint64_t allocs, rec_u128_t bytes) {
    if (peak > UINT64_MAX - s_heap_live) { enc_heap_invalidate_locked(); return; }
    heap_update_windows_locked(peak, s_heap_live + peak, 0u);
    s_global_alloc_count += allocs;
    s_global_alloc_bytes = u128_add128(s_global_alloc_bytes, bytes);
    s_heap_live += live;
    for (size_t k = s_window_count; k > 0u; --k) s_win_state[k - 1u].new_live += live;
}

static void enc_free(const void *ptr) {
    if (!s_rec_enabled || recording_full() || s_heap_invalid || !s_heap_tab || !ptr) return;
    size_t mask = s_heap_cap - 1u, i = heap_hash(ptr) & mask;
    while (s_heap_tab[i].ptr && s_heap_tab[i].ptr != ptr) i = (i + 1u) & mask;
    if (!s_heap_tab[i].ptr) return;
    uint64_t bytes = s_heap_tab[i].bytes, birth = s_heap_tab[i].birth_epoch;
    s_heap_live -= bytes;
    for (size_t k = s_window_count; k > 0u; --k)
        if (birth >= s_win_state[k - 1u].start_epoch) s_win_state[k - 1u].new_live -= bytes;
    size_t hole = i;
    for (size_t j = (hole + 1u) & mask; s_heap_tab[j].ptr; j = (j + 1u) & mask) {
        size_t ideal = heap_hash(s_heap_tab[j].ptr) & mask;
        if (((j - ideal) & mask) >= ((j - hole) & mask)) { s_heap_tab[hole] = s_heap_tab[j]; hole = j; }
    }
    s_heap_tab[hole].ptr = NULL;
    s_heap_used--;
}

static void enc_http_copy_batch(uint64_t ops, uint64_t bytes) {
    if (!ops || !bytes || !s_rec_enabled || recording_full()) return;
    s_global_copy_ops = u128_add(s_global_copy_ops, ops);
    s_global_copy_bytes = u128_add(s_global_copy_bytes, bytes);
}

static void enc_heap_batch(const rec_heap_summary_t *sum, const rec_live_slot_t *live, size_t cnt) {
    if (!s_rec_enabled || recording_full() || s_heap_invalid) return;
    uint64_t live_bytes = 0u;
    for (size_t i = 0u; i < cnt; i++) {
        if (live[i].bytes > UINT64_MAX - live_bytes) { enc_heap_invalidate_locked(); return; }
        live_bytes += live[i].bytes;
    }
    enc_heap_apply_delta(sum->peak_over_entry, live_bytes, sum->transient_allocs,
                         (rec_u128_t){sum->transient_bytes_hi, sum->transient_bytes_lo});
    for (size_t i = 0u; !s_heap_invalid && i < cnt; i++)
        enc_insert_slot((const void *)(uintptr_t)live[i].ptr, live[i].bytes, s_heap_epoch);
}
static void enc_heap_mark(uint64_t tid, uint64_t gen, const rec_heap_mark_t *m) {
    if (!s_rec_enabled || recording_full() || s_heap_invalid) return;
    if (m->cnt && !gen_map_add(tid, gen, s_heap_epoch, m->cnt)) { enc_heap_invalidate_locked(); return; }
    enc_heap_apply_delta(m->peak, m->live, m->allocs, (rec_u128_t){m->bytes_hi, m->bytes_lo});
}
static void enc_free_gen(uint64_t tid, uint64_t gen, const rec_free_gen_t *fg) {
    if (!s_rec_enabled || recording_full() || s_heap_invalid) return;
    uint64_t ep = gen_map_take(tid, gen, fg->cnt);
    if (ep == UINT64_MAX || fg->bytes > s_heap_live) { enc_heap_invalidate_locked(); return; }
    s_heap_live -= fg->bytes;
    for (size_t k = s_window_count; k > 0u; --k)
        if (ep >= s_win_state[k - 1u].start_epoch) s_win_state[k - 1u].new_live -= fg->bytes;
}
static void enc_heap_pin(uint64_t tid, const rec_pin_slot_t *pins, size_t cnt) {
    if (!s_rec_enabled || recording_full() || s_heap_invalid) return;
    for (size_t i = 0u; !s_heap_invalid && i < cnt; i++) {
        uint64_t ep = gen_map_take(tid, pins[i].gen, 1u);
        if (ep == UINT64_MAX) { enc_heap_invalidate_locked(); return; }
        enc_insert_slot((const void *)(uintptr_t)pins[i].ptr, pins[i].bytes, ep);
    }
}

void slime_runtime_record_tls_flush(void) {
    if (!atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return;
    rec_tls_t *t = s_tls_ptr;
    if (rec_tls_has_any(t)) {
        rec_enqueue(REC_OP_NONE, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
    }
}

static void rec_invalidate_heap(void) {
    atomic_store_explicit(&slime_record_heap_active, 0, memory_order_release);
    rec_enqueue(REC_OP_HEAP_INVALID, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
}

void slime_runtime_record_alloc(const void *ptr, uint64_t bytes) {
    if (!atomic_load_explicit(&slime_record_heap_active, memory_order_relaxed)) return;
    uint64_t p = (uint64_t)(uintptr_t)ptr;
    if (!p) { rec_invalidate_heap(); return; }
    uint64_t epoch = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
    rec_tls_t *t = rec_tls_ensure(epoch);
    if (!t || bytes > UINT64_MAX - t->local_live) { rec_invalidate_heap(); return; }
    if (t->live_n >= REC_TLS_LIVE_MAX) {
        if (!t->raw || !rec_stage_heap_in_tls_extra(t, 0u)) {
            rec_enqueue(REC_OP_NONE, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
            if (!atomic_load_explicit(&slime_record_heap_active, memory_order_relaxed)) return;
        }
    }
    size_t mask = REC_TLS_LIVE_CAP - 1u;
    size_t i = rec_ptr_hash(p) & mask;
    while (t->live[i].ptr) {
        if (t->live[i].ptr == p) { rec_invalidate_heap(); return; }
        i = (i + 1u) & mask;
    }
    t->live[i] = (rec_pin_slot_t){.ptr = p, .bytes = bytes, .gen = t->sync_gen};
    t->live_mask[i >> 6] |= (1ULL << (i & 63u));
    t->live_n++; t->cur_cnt++;
    t->local_live += bytes;
    if (t->local_peak < t->local_live) t->local_peak = t->local_live;
    t->transient_allocs++;
    t->transient_bytes = u128_add(t->transient_bytes, bytes);
}

static inline int rec_tls_cancel_free(rec_tls_t *t, uint64_t epoch, uint64_t p) {
    if (!t || t->epoch != epoch || t->live_n == 0u) return 0;
    size_t mask = REC_TLS_LIVE_CAP - 1u, i = rec_ptr_hash(p) & mask;
    while (t->live[i].ptr && t->live[i].ptr != p) i = (i + 1u) & mask;
    if (t->live[i].ptr != p) return 0;
    uint64_t bytes = t->live[i].bytes, bgen = t->live[i].gen;
    size_t hole = i;
    if (bgen != t->sync_gen) {
        if (t->free_n >= REC_TLS_FREE_CAP || (!t->raw && !(t->raw = rec_tls_alloc_slab()))) return 0;
        if ((t->cur_cnt || t->transient_allocs || t->local_peak) &&
            !rec_stage_heap_mark_extra(t, sizeof(rec_ev_hdr_t) + sizeof(rec_free_gen_t))) return 0;
        uint8_t *rd = t->raw->data;
        if (t->last_fg_off != SIZE_MAX && t->last_fg_gen == bgen) {
            if (bytes <= UINT64_MAX - t->last_fg_bytes) {
                t->last_fg_bytes += bytes; t->last_fg_cnt++;
                goto cancel_slot;
            }
        }
        size_t need = sizeof(rec_ev_hdr_t) + sizeof(rec_free_gen_t);
        if (need > REC_TLS_RAW_BYTES - t->raw_used) return 0;
        rec_clear_last_fg(t);
        rec_ev_hdr_t h = {.op = REC_OP_FREE_GEN, .len1 = (uint32_t)sizeof(rec_free_gen_t), .handle = t->tid, .ns = bgen};
        rec_free_gen_t fg = {bytes, 1u};
        t->last_fg_off = t->raw_used; t->last_fg_gen = bgen;
        t->last_fg_bytes = bytes; t->last_fg_cnt = 1u;
        memcpy(rd + t->raw_used, &h, sizeof(h));
        memcpy(rd + t->raw_used + sizeof(h), &fg, sizeof(fg));
        t->raw_used += need;
    } else {
        t->cur_cnt--;
        t->local_live -= bytes;
    }
cancel_slot:
    for (size_t j = (hole + 1u) & mask; t->live[j].ptr; j = (j + 1u) & mask) {
        size_t ideal = rec_ptr_hash(t->live[j].ptr) & mask;
        if (((j - ideal) & mask) >= ((j - hole) & mask)) { t->live[hole] = t->live[j]; hole = j; }
    }
    t->live[hole].ptr = 0u;
    t->live_mask[hole >> 6] &= ~(1ULL << (hole & 63u));
    t->live_n--;
    return bgen != t->sync_gen ? 2 : 1;
}

void slime_runtime_record_free_release(void *ptr) {
    if (!ptr) return;
    if (!atomic_load_explicit(&slime_record_heap_active, memory_order_relaxed)) { free(ptr); return; }
    uint64_t epoch = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
    uint64_t p = (uint64_t)(uintptr_t)ptr;
    int rc = rec_tls_cancel_free(s_tls_ptr, epoch, p);
    if (rc == 1) { free(ptr); return; }
    rec_tls_t *t = rec_tls_ensure(epoch);
    if (rc == 2) {
        /* Defer libc free() until FREE_GEN is committed to s_q_head (keep live[] intact). */
        if (!t->free_q && !(t->free_q = (void **)malloc((size_t)REC_TLS_FREE_CAP * sizeof(void *)))) {
            rec_flush_release(t, 0); free(ptr); return;
        }
        t->free_q[t->free_n++] = ptr;
        if (t->free_n == REC_TLS_FREE_CAP) rec_flush_release(t, 0);
        return;
    }
    if (t && !t->raw) t->raw = rec_tls_alloc_slab();
    /* Stage REC_OP_FREE before libc free() can reuse the address across threads. */
    if (t && t->raw && t->free_n < REC_TLS_FREE_CAP &&
        (t->free_q || (t->free_q = (void **)malloc((size_t)REC_TLS_FREE_CAP * sizeof(void *)))) &&
        rec_stage_heap_in_tls_extra(t, sizeof(rec_ev_hdr_t))) {
        rec_ev_hdr_t h = {.op = REC_OP_FREE, .handle = p};
        rec_clear_last_fg(t);
        memcpy(t->raw->data + t->raw_used, &h, sizeof(h));
        t->raw_used += sizeof(h);
        t->free_q[t->free_n++] = ptr;
        if (t->free_n == REC_TLS_FREE_CAP)
            rec_enqueue(REC_OP_NONE, 0u, 0u, 0u, 0u, NULL, NULL, 0u, NULL, 0u);
        return;
    }
    rec_enqueue(REC_OP_FREE, 0u, 0u, p, 0u, NULL, NULL, 0u, NULL, 0u);
    free(ptr);
}

void slime_runtime_record_free(const void *ptr) {
    if (!ptr || !atomic_load_explicit(&slime_record_heap_active, memory_order_relaxed)) return;
    uint64_t epoch = atomic_load_explicit(&s_q_epoch, memory_order_acquire);
    uint64_t p = (uint64_t)(uintptr_t)ptr;
    int rc = rec_tls_cancel_free(s_tls_ptr, epoch, p);
    if (rc == 1) return;
    rec_enqueue(rc == 2 ? REC_OP_NONE : REC_OP_FREE, 0u, 0u, p, 0u, NULL, NULL, 0u, NULL, 0u);
}
