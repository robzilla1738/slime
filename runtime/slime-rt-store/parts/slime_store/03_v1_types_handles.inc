
/* ============================================================================
 * Versioned v0.0.7 storage runtime (`slime_store_v1_*`)
 * ============================================================================ */

#define SLIME_DEFAULT_BUSY_TIMEOUT_MS 5000u
#define SLIME_MAX_RESULT_BYTES        (64u * 1024u * 1024u)
#define SLIME_MAX_RESULT_ROWS         1000000u
#define SLIME_LAST_ERR_CAP            256u
#define SLIME_JSON_MAX_DEPTH          64u
#define SLIME_MAX_HANDLE_SLOTS        (1u << 20)

typedef enum {
    HK_NONE = 0,
    HK_CONN = 1,
    HK_STMT = 2,
    HK_TX = 3,
    HK_ROWS = 4
} handle_kind_t;

typedef struct {
    void *ptr;
    uint32_t gen;
    uint32_t in_flight;
    uint8_t kind;
    uint8_t last_kind;
    bool closing;
    bool retired;
} handle_slot_t;

typedef struct {
    uint8_t *data;
    size_t len;
    size_t cap;
#ifdef SLIME_STORE_RECORDING
    size_t limit; /* Zero means unlimited. */
    bool truncated;
#endif
} byte_buf_t;

#ifdef SLIME_STORE_RECORDING
typedef struct str_list {
    char **items;
    size_t count;
    size_t cap;
} str_list_t;

/* Only a schema-stable connection can refer to an earlier row baseline.
 * Buffers hold changes for the current transaction, never whole tables. */
enum { RECORD_SCAN_SLOTS = 8 };
typedef struct {
    char *table;
    char *ddl;
    size_t ddl_len;
    uint64_t ddl_schema_version;
    sqlite3_stmt *stmt;
    size_t prestate_hint;
    bool rowids, baseline;
    byte_buf_t changes;
    uint32_t entries;
    byte_buf_t ref_tpl;
    size_t ref_ddl_len;
    uint64_t ref_schema_ver;
    byte_buf_t cols_tpl;
    uint64_t cols_schema_ver;
} record_scan_t;

typedef struct {
    sqlite3_stmt *schema;
    sqlite3_stmt *user;
    sqlite3_stmt *ddl;
    sqlite3_stmt *data;
    bool delta_enabled, observed, stale, has_history, user_observed;
    uint64_t schema_version, data_version, user_version;
    record_scan_t scans[RECORD_SCAN_SLOTS];
    byte_buf_t scratch;
    size_t commit_hint;
    size_t next;
} record_queries_t;
#endif

typedef struct v1_stmt v1_stmt_t;
typedef struct v1_tx v1_tx_t;
typedef struct v1_conn v1_conn_t;

typedef struct {
    _Atomic uint32_t refs;
    uint32_t col_count;
    char **names;
    size_t *lens;
} v1_col_meta_t;

static void col_meta_release(v1_col_meta_t *m) {
    if (!m) return;
    if (atomic_fetch_sub_explicit(&m->refs, 1u, memory_order_acq_rel) == 1u) {
        if (m->names) {
            for (uint32_t c = 0u; c < m->col_count; ++c) free(m->names[c]);
            free(m->names);
        }
        free(m->lens);
        free(m);
    }
}

struct v1_stmt {
    slime_store_handle_t self_h;
    slime_store_handle_t conn_h;
    slime_store_handle_t tx_h;
    sqlite3_stmt *raw;
    v1_col_meta_t *col_meta;
    bool closed;
    v1_stmt_t *next;
    v1_stmt_t *prev;
#ifdef SLIME_STORE_RECORDING
    str_list_t touched_tables;
    bool tables_incomplete;
    bool saw_ddl;
    bool tx_control, destructive_ddl, saw_pragma_write;
#endif
};

struct v1_tx {
    slime_store_handle_t self_h;
    slime_store_handle_t conn_h;
    uint64_t schema_version;
    bool closed;
#ifdef SLIME_STORE_RECORDING
    str_list_t captured_tables;
    uint8_t captured_mask;
    size_t prestate_bytes_used;
    bool prestate_incomplete;
    bool reconcile, untracked_write, saw_pragma_write;
    bool versions_valid;
    uint64_t user_version;
    uint64_t intent_schema;
    uint64_t intent_user;
    size_t change_bytes;
#endif
};

struct v1_conn {
    slime_store_handle_t self_h;
    pthread_mutex_t mu;
    sqlite3 *raw;
    _Atomic(sqlite3 *) raw_atomic;
    bool is_memory;
    uint32_t busy_timeout_ms;
    uint64_t conn_deadline_ns;
    uint64_t op_deadline_ns;
    uint64_t op_timeout_end_ns;
    bool op_hit_deadline;
    atomic_bool cancelled;
    bool expect_schema_ver;
    uint64_t expected_schema_ver;
    slime_store_handle_t active_tx_h;
    v1_tx_t *active_tx;
    v1_stmt_t *stmts_head;
    uint32_t active_stmts;
    int last_db_err;
    int last_sqlite_ext_err;
    char last_err_msg[SLIME_LAST_ERR_CAP];
#ifdef SLIME_STORE_RECORDING
    slime_store_record_cb_t recorder_cb;
    void *recorder_ctx;
    size_t max_prestate_bytes;
    uint64_t event_seq;
    bool (*record_full)(void);
    bool (*public_column)(const char *);
    bool in_prestate;
    record_queries_t queries;
    v1_stmt_t *preparing_stmt;
#endif
#ifdef SLIME_STORE_FAULT_INJECT
    slime_store_fault_kind_t fault_kind;
    uint32_t fault_target_op;
    uint32_t fault_countdown;
    bool fault_sticky;
#ifdef SLIME_STORE_RECORDING
    const char *deny_version_once;
#endif
    slime_store_barrier_cb_t barrier_cb;
    void *barrier_ctx;
#endif
};

typedef struct {
    uint8_t type;
    union {
        int64_t i64;
        double f64;
        struct {
            uint8_t *ptr;
            size_t len;
        } bytes;
    } v;
} owned_cell_t;

#define SLIME_ROWS_INLINE_COLS 4u

typedef struct {
    uint32_t col_count;
    uint32_t row_count;
    uint32_t row_cap;
    v1_col_meta_t *col_meta;
    owned_cell_t **rows;
    owned_cell_t *inline_rows[1];
    owned_cell_t inline_cells[SLIME_ROWS_INLINE_COLS];
    size_t total_bytes;
} v1_rows_t;

static pthread_mutex_t g_handles_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t g_handles_cond = PTHREAD_COND_INITIALIZER;
static handle_slot_t *g_slots = NULL;
static uint32_t g_slot_cap = 0u; /* slot 0 is permanently unused */
static _Thread_local int g_last_trap_code = 0;

uint64_t slime_store_v1_monotonic_now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0ULL;
    }
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

int slime_store_v1_last_trap_code(void) {
    return g_last_trap_code;
}

static void sleep_ns(uint64_t ns) {
    if (ns == 0ULL) return;
    struct timespec req;
    req.tv_sec = (time_t)(ns / 1000000000ULL);
    req.tv_nsec = (long)(ns % 1000000000ULL);
    nanosleep(&req, NULL);
}

static slime_store_handle_t pack_handle(uint32_t gen, uint32_t slot) {
    return ((uint64_t)gen << 32) | (uint64_t)slot;
}

static uint32_t handle_slot(slime_store_handle_t h) {
    return (uint32_t)(h & 0xffffffffULL);
}

static uint32_t handle_gen(slime_store_handle_t h) {
    return (uint32_t)(h >> 32);
}

static int stale_err_for_kind(uint8_t kind) {
    if (kind == HK_STMT) return SLIME_DB_ERR_FINALIZED_HANDLE;
    if (kind == HK_TX) return SLIME_DB_ERR_TX_ALREADY_CLOSED;
    return SLIME_DB_ERR_STALE_HANDLE;
}

static int handle_alloc(handle_kind_t kind, void *ptr, slime_store_handle_t *out_h) {
    g_last_trap_code = 0;
#ifdef SLIME_STORE_FAULT_INJECT
    if (atomic_exchange(&g_test_handle_alloc_fail, false)) return SLIME_DB_ERR_OTHER;
#endif
    pthread_mutex_lock(&g_handles_mu);
    uint32_t chosen = 0u;
    for (uint32_t i = 1u; i < g_slot_cap; ++i) {
        if (g_slots[i].kind == HK_NONE && !g_slots[i].retired && !g_slots[i].closing) {
            chosen = i;
            break;
        }
    }
    if (chosen == 0u) {
        uint32_t new_cap = g_slot_cap == 0u ? 64u : g_slot_cap * 2u;
        if (new_cap <= g_slot_cap || new_cap > SLIME_MAX_HANDLE_SLOTS) {
            pthread_mutex_unlock(&g_handles_mu);
            g_last_trap_code = SLIME_STORE_TRAP_GENERATION_EXHAUSTED;
            return SLIME_DB_ERR_OTHER;
        }
        handle_slot_t *grown = (handle_slot_t *)slime_store_realloc(g_slots, (size_t)new_cap * sizeof(handle_slot_t));
        if (!grown) {
            pthread_mutex_unlock(&g_handles_mu);
            return SLIME_DB_ERR_OTHER;
        }
        uint32_t start = g_slot_cap == 0u ? 1u : g_slot_cap;
        memset(grown + start, 0, (size_t)(new_cap - start) * sizeof(handle_slot_t));
        if (g_slot_cap == 0u) {
            memset(grown, 0, sizeof(handle_slot_t));
        }
        for (uint32_t i = start; i < new_cap; ++i) {
            grown[i].gen = 1u;
        }
        g_slots = grown;
        g_slot_cap = new_cap;
        chosen = start;
    }
    if (g_slots[chosen].gen == 0u) {
        g_slots[chosen].gen = 1u;
    }
    g_slots[chosen].ptr = ptr;
    g_slots[chosen].kind = (uint8_t)kind;
    g_slots[chosen].last_kind = (uint8_t)kind;
    g_slots[chosen].in_flight = 0u;
    g_slots[chosen].closing = false;
    *out_h = pack_handle(g_slots[chosen].gen, chosen);
    pthread_mutex_unlock(&g_handles_mu);
    return SLIME_DB_OK;
}

static int handle_acquire(slime_store_handle_t h, handle_kind_t expected, void **out_ptr) {
    uint32_t slot = handle_slot(h);
    uint32_t gen = handle_gen(h);
    if (h == SLIME_STORE_HANDLE_INVALID || slot == 0u || gen == 0u) {
        return stale_err_for_kind((uint8_t)expected);
    }
    pthread_mutex_lock(&g_handles_mu);
    if (slot >= g_slot_cap) {
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind((uint8_t)expected);
    }
    handle_slot_t *e = &g_slots[slot];
    if (e->kind != (uint8_t)expected || e->gen != gen || e->closing || !e->ptr) {
        uint8_t lk = e->kind != HK_NONE ? e->kind : e->last_kind;
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind(lk != HK_NONE ? lk : (uint8_t)expected);
    }
    e->in_flight += 1u;
    *out_ptr = e->ptr;
    pthread_mutex_unlock(&g_handles_mu);
    return SLIME_DB_OK;
}

static void handle_release(slime_store_handle_t h) {
    uint32_t slot = handle_slot(h);
    pthread_mutex_lock(&g_handles_mu);
    if (slot > 0u && slot < g_slot_cap && g_slots[slot].in_flight > 0u) {
        g_slots[slot].in_flight -= 1u;
        if (g_slots[slot].closing && g_slots[slot].in_flight == 0u) {
            pthread_cond_broadcast(&g_handles_cond);
        }
    }
    pthread_mutex_unlock(&g_handles_mu);
}

static int handle_begin_close(slime_store_handle_t h, handle_kind_t expected, void **out_ptr) {
    uint32_t slot = handle_slot(h);
    uint32_t gen = handle_gen(h);
    if (h == SLIME_STORE_HANDLE_INVALID || slot == 0u || gen == 0u) {
        return stale_err_for_kind((uint8_t)expected);
    }
    pthread_mutex_lock(&g_handles_mu);
    if (slot >= g_slot_cap) {
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind((uint8_t)expected);
    }
    handle_slot_t *e = &g_slots[slot];
    if (e->kind != (uint8_t)expected || e->gen != gen || e->closing || !e->ptr) {
        uint8_t lk = e->kind != HK_NONE ? e->kind : e->last_kind;
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind(lk != HK_NONE ? lk : (uint8_t)expected);
    }
    e->closing = true;
    void *ptr = e->ptr;
    while (g_slots[slot].in_flight > 0u) {
        pthread_cond_wait(&g_handles_cond, &g_handles_mu);
    }
    *out_ptr = ptr;
    pthread_mutex_unlock(&g_handles_mu);
    return SLIME_DB_OK;
}

/* Atomically pins the owning connection BEFORE marking a child stmt/tx closing.
 * Prevents `close_cleanup` from racing with `finalize`/`commit`/`rollback` on `stmts_head`/`active_tx`. */
static int handle_begin_close_child(
    slime_store_handle_t child_h,
    handle_kind_t expected,
    void **out_child,
    slime_store_handle_t *out_conn_h,
    v1_conn_t **out_conn
) {
    uint32_t cslot = handle_slot(child_h);
    uint32_t cgen = handle_gen(child_h);
    if (child_h == SLIME_STORE_HANDLE_INVALID || cslot == 0u || cgen == 0u) {
        return stale_err_for_kind((uint8_t)expected);
    }
    pthread_mutex_lock(&g_handles_mu);
    if (cslot >= g_slot_cap) {
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind((uint8_t)expected);
    }
    handle_slot_t *ce = &g_slots[cslot];
    if (ce->kind != (uint8_t)expected || ce->gen != cgen || ce->closing || !ce->ptr) {
        uint8_t lk = ce->kind != HK_NONE ? ce->kind : ce->last_kind;
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind(lk != HK_NONE ? lk : (uint8_t)expected);
    }
    void *child_ptr = ce->ptr;
    slime_store_handle_t conn_h = expected == HK_STMT
        ? ((v1_stmt_t *)child_ptr)->conn_h
        : ((v1_tx_t *)child_ptr)->conn_h;
    uint32_t pslot = handle_slot(conn_h);
    uint32_t pgen = handle_gen(conn_h);
    if (conn_h == SLIME_STORE_HANDLE_INVALID || pslot == 0u || pgen == 0u || pslot >= g_slot_cap) {
        pthread_mutex_unlock(&g_handles_mu);
        return SLIME_DB_ERR_STALE_HANDLE;
    }
    handle_slot_t *pe = &g_slots[pslot];
    if (pe->kind != HK_CONN || pe->gen != pgen || pe->closing || !pe->ptr) {
        pthread_mutex_unlock(&g_handles_mu);
        return SLIME_DB_ERR_STALE_HANDLE;
    }
    /* Pin parent connection and claim child teardown in one critical section. */
    pe->in_flight += 1u;
    ce->closing = true;
    v1_conn_t *conn_ptr = (v1_conn_t *)pe->ptr;
    while (g_slots[cslot].in_flight > 0u) {
        pthread_cond_wait(&g_handles_cond, &g_handles_mu);
    }
    *out_child = child_ptr;
    *out_conn_h = conn_h;
    *out_conn = conn_ptr;
    pthread_mutex_unlock(&g_handles_mu);
    return SLIME_DB_OK;
}

static void handle_abort_close(slime_store_handle_t h) {
    uint32_t slot = handle_slot(h);
    pthread_mutex_lock(&g_handles_mu);
    if (slot > 0u && slot < g_slot_cap) {
        g_slots[slot].closing = false;
        pthread_cond_broadcast(&g_handles_cond);
    }
    pthread_mutex_unlock(&g_handles_mu);
}

static void handle_finish_close(slime_store_handle_t h) {
    uint32_t slot = handle_slot(h);
    pthread_mutex_lock(&g_handles_mu);
    if (slot > 0u && slot < g_slot_cap) {
        handle_slot_t *e = &g_slots[slot];
        e->last_kind = e->kind;
        e->kind = HK_NONE;
        e->ptr = NULL;
        e->closing = false;
        e->in_flight = 0u;
        if (e->gen == UINT32_MAX) {
            e->retired = true;
        } else {
            e->gen += 1u;
        }
        pthread_cond_broadcast(&g_handles_cond);
    }
    pthread_mutex_unlock(&g_handles_mu);
}
