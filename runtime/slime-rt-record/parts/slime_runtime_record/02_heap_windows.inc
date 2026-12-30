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

