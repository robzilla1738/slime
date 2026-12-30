#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
/* C11 grant-enforced Db bridge wrapping `slime_store_v1_*` (SLIME_GRANT_DB). */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_store.h"

#include <limits.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

#ifdef SLIME_HAS_TASKS
#include <stdatomic.h>
extern int slime_task_run_blocking_current(
    int (*fn)(void *ctx), void *ctx, void (*destroy)(void *ctx), uint64_t deadline_ns, int *out_rc);
#endif

static char *dup_cstr(const uint8_t *ptr, uint64_t len) {
    if (len >= (uint64_t)SIZE_MAX || (len > 0 && (!ptr || memchr(ptr, 0, (size_t)len)))) return NULL;
    char *s = (char *)malloc((size_t)len + 1u);
    if (!s) return NULL;
    if (len > 0) memcpy(s, ptr, (size_t)len);
    s[len] = '\0';
    return s;
}

static int path_sep(char c) { return c == '/' || c == '\\'; }

static int canon_parent_path(const char *path, char out[PATH_MAX]) {
    if (!path || path[0] == '\0') return 0;
    const char *slash = NULL;
    for (const char *p = path; *p; p++) {
        if (path_sep(*p)) slash = p;
    }
    char parent[PATH_MAX];
    const char *base = path;
    if (slash) {
        size_t plen = (size_t)(slash - path);
        if (plen == 0) {
            strcpy(parent, "/");
        } else if (plen >= sizeof(parent)) {
            return 0;
        } else {
            memcpy(parent, path, plen);
            parent[plen] = '\0';
        }
        base = slash + 1;
    } else {
        strcpy(parent, ".");
    }
    if (base[0] == '\0' || strcmp(base, ".") == 0 || strcmp(base, "..") == 0) return 0;
    char rp[PATH_MAX];
    if (!realpath(parent, rp)) return 0;
    size_t rlen = strlen(rp);
    size_t blen = strlen(base);
    int need_slash = (rlen > 0 && rp[rlen - 1] != '/');
    if (rlen + (size_t)need_slash + blen + 1u > PATH_MAX) return 0;
    memcpy(out, rp, rlen);
    if (need_slash) out[rlen++] = '/';
    memcpy(out + rlen, base, blen + 1u);
    return 1;
}

static int db_path_granted(const char *req) {
    const char *grant = getenv("SLIME_GRANT_DB");
    if (!grant || grant[0] == '\0' || !req || req[0] == '\0') return 0;
    if (strcmp(req, ":memory:") == 0) return strcmp(grant, ":memory:") == 0;
    struct stat st;
    if (lstat(req, &st) == 0 && S_ISLNK(st.st_mode)) return 0;
    char rcanon[PATH_MAX];
    if (!canon_parent_path(req, rcanon)) return 0;
    size_t glen = strlen(grant);
    if (path_sep(grant[glen - 1])) {
        char gdir[PATH_MAX];
        if (!realpath(grant, gdir)) return 0;
        size_t dlen = strlen(gdir);
        return strncmp(rcanon, gdir, dlen) == 0
            && (dlen > 0 && (path_sep(gdir[dlen - 1]) || path_sep(rcanon[dlen]) || rcanon[dlen] == '\0'));
    }
    char gcanon[PATH_MAX];
    if (!canon_parent_path(grant, gcanon)) return 0;
    return strcmp(rcanon, gcanon) == 0;
}

#ifdef SLIME_STORE_RECORDING
extern _Atomic uint8_t slime_record_enabled;
extern void slime_runtime_record_attach_db(uint64_t conn);
extern void slime_runtime_record_tls_flush(void);
#endif
#ifdef SLIME_STORE_FAULT_INJECT
#include <stdatomic.h>
static _Atomic uint64_t s_barrier_conn = 0;
#endif

#ifdef SLIME_HAS_TASKS
typedef struct {
    _Atomic int refs;
    _Atomic uint8_t abandoned;
    int kind; /* 0 open, 1 begin_tx, 2 query, 3 exec, 4 commit, 5 rollback */
    char *path;
    uint64_t h_in;
    uint64_t dl;
    uint64_t h_out;
    uint64_t changes;
    int rc;
} db_blk_job_t;

static void db_blk_unref(void *ptr) {
    db_blk_job_t *j = (db_blk_job_t *)ptr;
    if (atomic_fetch_sub_explicit(&j->refs, 1, memory_order_acq_rel) == 1) {
        if (atomic_load_explicit(&j->abandoned, memory_order_acquire) && j->rc == SLIME_DB_OK && j->h_out != 0) {
            if (j->kind == 0) (void)slime_store_v1_close(j->h_out);
            else if (j->kind == 1) (void)slime_store_v1_rollback(j->h_out);
            else if (j->kind == 2) (void)slime_store_v1_rows_free(j->h_out);
        }
        free(j->path);
        free(j);
    }
}

static void db_rec_tls_flush(void) {
#ifdef SLIME_STORE_RECORDING
    if (atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) slime_runtime_record_tls_flush();
#endif
}

static int db_blk_run(void *ptr) {
    db_blk_job_t *j = (db_blk_job_t *)ptr;
    switch (j->kind) {
        case 0: j->rc = slime_store_v1_open(j->path, j->dl, &j->h_out); break;
        case 1: j->rc = slime_store_v1_begin_immediate(j->h_in, j->dl, &j->h_out); break;
        case 2: j->rc = slime_store_v1_query_owned(j->h_in, j->dl, &j->h_out); break;
        case 3: j->rc = slime_store_v1_stmt_exec(j->h_in, j->dl, &j->changes); break;
        case 4: j->rc = slime_store_v1_commit(j->h_in); break;
        default: j->rc = slime_store_v1_rollback(j->h_in); break;
    }
    db_rec_tls_flush();
    return 0;
}

static int db_blk_dispatch(int kind, char *path, uint64_t h_in, uint64_t dl, uint64_t *out_h, uint64_t *out_changes) {
    db_blk_job_t *j = (db_blk_job_t *)calloc(1, sizeof(*j));
    if (!j) { free(path); return SLIME_DB_ERR_OTHER; }
    *j = (db_blk_job_t){ .kind = kind, .path = path, .h_in = h_in, .dl = dl };
    atomic_init(&j->refs, 2);
    atomic_init(&j->abandoned, 0);
    int out_rc = 0;
    uint64_t wait_dl = (kind == 4 || kind == 5 || dl == 0) ? UINT64_MAX : dl;
    db_rec_tls_flush();
    int brc = slime_task_run_blocking_current(db_blk_run, j, db_blk_unref, wait_dl, &out_rc);
    if (brc != 0) {
        atomic_store_explicit(&j->abandoned, 1, memory_order_release);
        db_blk_unref(j);
        if (brc == -2) return SLIME_DB_ERR_TIMED_OUT;
        if (brc == -3) return SLIME_DB_ERR_BUSY;
        return SLIME_DB_ERR_IO;
    }
    int rc = j->rc;
    if (out_h) *out_h = j->h_out;
    if (out_changes) *out_changes = j->changes;
    db_blk_unref(j);
    return rc;
}
#endif

uint32_t slime_cap_db_open(const uint8_t *path, uint64_t len, uint64_t dl, uint64_t *out_conn) {
    char *p = dup_cstr(path, len);
    if (!p) return (uint32_t)SLIME_DB_ERR_INVALID_SQL;
    if (!db_path_granted(p)) {
        free(p);
        return (uint32_t)SLIME_DB_ERR_PERMISSION_DENIED;
    }
    slime_store_handle_t h = 0;
#ifdef SLIME_HAS_TASKS
    int rc = db_blk_dispatch(0, p, 0, dl, &h, NULL);
#else
    int rc = slime_store_v1_open(p, dl, &h);
    free(p);
#endif
    if (rc == SLIME_DB_OK) {
#ifdef SLIME_STORE_RECORDING
        slime_runtime_record_attach_db(h);
#endif
#ifdef SLIME_STORE_FAULT_INJECT
        s_barrier_conn = h;
#endif
    }
    if (out_conn) *out_conn = h;
    return (uint32_t)rc;
}

uint32_t slime_cap_db_dbconn_prepare(
    uint64_t conn, const uint8_t *sql, uint64_t len, uint64_t *out_stmt) {
    char *s = dup_cstr(sql, len);
    if (!s) return (uint32_t)SLIME_DB_ERR_INVALID_SQL;
    slime_store_handle_t h = 0;
    int rc = slime_store_v1_prepare(conn, s, &h);
    free(s);
    if (out_stmt) *out_stmt = h;
    return (uint32_t)rc;
}

uint32_t slime_cap_db_dbconn_begin_tx(uint64_t conn, uint64_t dl, uint64_t *out_tx) {
    slime_store_handle_t h = 0;
#ifdef SLIME_HAS_TASKS
    int rc = db_blk_dispatch(1, NULL, conn, dl, &h, NULL);
#else
    int rc = slime_store_v1_begin_immediate(conn, dl, &h);
#endif
    if (out_tx) *out_tx = h;
    return (uint32_t)rc;
}

uint32_t slime_cap_db_dbconn_set_busy_deadline(uint64_t conn, uint64_t dl) {
    return (uint32_t)slime_store_v1_set_busy_deadline(conn, dl);
}

uint32_t slime_cap_db_dbconn_schema_version(uint64_t conn, uint64_t *out_ver) {
    return (uint32_t)slime_store_v1_schema_version(conn, out_ver);
}

uint32_t slime_cap_db_dbconn_close(uint64_t conn) {
    return (uint32_t)slime_store_v1_close(conn);
}

uint32_t slime_cap_db_dbstmt_bind_i64(uint64_t stmt, int32_t idx, int64_t val) {
    return (uint32_t)slime_store_v1_bind_i64(stmt, idx, val);
}

uint32_t slime_cap_db_dbstmt_bind_f64(uint64_t stmt, int32_t idx, double val) {
    return (uint32_t)slime_store_v1_bind_f64(stmt, idx, val);
}

uint32_t slime_cap_db_dbstmt_bind_text(
    uint64_t stmt, int32_t idx, const uint8_t *text, uint64_t len) {
    return (uint32_t)slime_store_v1_bind_text(stmt, idx, (const char *)text, (size_t)len);
}

uint32_t slime_cap_db_dbstmt_bind_blob(
    uint64_t stmt, int32_t idx, const uint8_t *data, uint64_t len) {
    return (uint32_t)slime_store_v1_bind_blob(stmt, idx, data, (size_t)len);
}

uint32_t slime_cap_db_dbstmt_bind_null(uint64_t stmt, int32_t idx) {
    return (uint32_t)slime_store_v1_bind_null(stmt, idx);
}

uint32_t slime_cap_db_dbstmt_query(uint64_t stmt, uint64_t dl, uint64_t *out_rows) {
    slime_store_handle_t h = 0;
#ifdef SLIME_HAS_TASKS
    int rc = db_blk_dispatch(2, NULL, stmt, dl, &h, NULL);
#else
    int rc = slime_store_v1_query_owned(stmt, dl, &h);
#endif
    if (out_rows) *out_rows = h;
    return (uint32_t)rc;
}

uint32_t slime_cap_db_dbstmt_exec(uint64_t stmt, uint64_t dl, uint64_t *out_changes) {
#ifdef SLIME_HAS_TASKS
    return (uint32_t)db_blk_dispatch(3, NULL, stmt, dl, NULL, out_changes);
#else
    return (uint32_t)slime_store_v1_stmt_exec(stmt, dl, out_changes);
#endif
}

uint32_t slime_cap_db_dbstmt_finalize(uint64_t stmt) {
    return (uint32_t)slime_store_v1_finalize(stmt);
}

uint32_t slime_cap_db_dbtx_commit(uint64_t tx) {
#ifdef SLIME_HAS_TASKS
    return (uint32_t)db_blk_dispatch(4, NULL, tx, UINT64_MAX, NULL, NULL);
#else
    return (uint32_t)slime_store_v1_commit(tx);
#endif
}

uint32_t slime_cap_db_dbtx_rollback(uint64_t tx) {
#ifdef SLIME_HAS_TASKS
    return (uint32_t)db_blk_dispatch(5, NULL, tx, UINT64_MAX, NULL, NULL);
#else
    return (uint32_t)slime_store_v1_rollback(tx);
#endif
}

uint32_t slime_cap_db_dbrows_col_count(uint64_t rows) {
    uint32_t n = 0;
    (void)slime_store_v1_rows_col_count(rows, &n);
    return n;
}

uint32_t slime_cap_db_dbrows_row_count(uint64_t rows) {
    uint32_t n = 0;
    (void)slime_store_v1_rows_row_count(rows, &n);
    return n;
}

uint32_t slime_cap_db_dbrows_col_name_ptr(
    uint64_t rows, uint32_t col, const uint8_t **out_ptr, uint64_t *out_len) {
    const char *p = NULL;
    size_t n = 0;
    int rc = slime_store_v1_rows_col_name(rows, col, &p, &n);
    if (out_ptr) *out_ptr = (const uint8_t *)p;
    if (out_len) *out_len = (uint64_t)n;
    return (uint32_t)rc;
}

uint32_t slime_cap_db_dbrows_cell_type(uint64_t rows, uint32_t row, uint32_t col, uint32_t *out_t) {
    uint8_t t = 0;
    int rc = slime_store_v1_rows_cell_type(rows, row, col, &t);
    if (out_t) *out_t = (uint32_t)t;
    return (uint32_t)rc;
}

uint32_t slime_cap_db_dbrows_cell_i64(uint64_t rows, uint32_t row, uint32_t col, int64_t *out_v) {
    return (uint32_t)slime_store_v1_rows_cell_i64(rows, row, col, out_v);
}

uint32_t slime_cap_db_dbrows_cell_f64(uint64_t rows, uint32_t row, uint32_t col, double *out_v) {
    return (uint32_t)slime_store_v1_rows_cell_f64(rows, row, col, out_v);
}

uint32_t slime_cap_db_dbrows_cell_bytes_ptr(
    uint64_t rows, uint32_t row, uint32_t col, const uint8_t **out_ptr, uint64_t *out_len) {
    const uint8_t *p = NULL;
    size_t n = 0;
    int rc = slime_store_v1_rows_cell_bytes(rows, row, col, &p, &n);
    if (out_ptr) *out_ptr = p;
    if (out_len) *out_len = (uint64_t)n;
    return (uint32_t)rc;
}

uint32_t slime_cap_db_dbrows_free(uint64_t rows) {
    return (uint32_t)slime_store_v1_rows_free(rows);
}

uint32_t slime_cap_db_canon_json(
    const uint8_t *input, uint64_t len, uint8_t **out_buf, uint64_t *out_len) {
    if (!out_buf || !out_len) return (uint32_t)SLIME_DB_ERR_RANGE;
    if (len > SIZE_MAX - 64u) return (uint32_t)SLIME_DB_ERR_RANGE;
    size_t cap = (size_t)len + 64u;
    char *buf = (char *)malloc(cap);
    if (!buf) return (uint32_t)SLIME_DB_ERR_OTHER;
    size_t need = 0u;
    int rc = slime_store_v1_canon_json((const char *)input, (size_t)len, buf, cap, &need);
    if (rc == SLIME_DB_ERR_RANGE && need > cap) {
        free(buf);
        buf = (char *)malloc(need ? need : 1u);
        if (!buf) return (uint32_t)SLIME_DB_ERR_OTHER;
        rc = slime_store_v1_canon_json((const char *)input, (size_t)len, buf, need, &need);
    }
    if (rc != SLIME_DB_OK) {
        free(buf);
        return (uint32_t)rc;
    }
    *out_buf = (uint8_t *)buf;
    *out_len = (uint64_t)need;
    return (uint32_t)SLIME_DB_OK;
}

void slime_cap_db_free_buf(uint8_t *buf) {
    free(buf);
}

void slime_cap_db_dbconn_last_error_detail(
    uint64_t conn, uint8_t *buf, uint64_t cap, uint64_t *out_len) {
    if (out_len) *out_len = 0u;
    if (!buf || cap == 0u) return;
    int db_err = 0, ext_err = 0;
    if (slime_store_v1_last_error(conn, &db_err, &ext_err, (char *)buf, (size_t)cap) == SLIME_DB_OK) {
        buf[cap - 1u] = '\0';
        if (out_len) *out_len = (uint64_t)strlen((const char *)buf);
    }
}

#ifdef SLIME_STORE_FAULT_INJECT
uint32_t slime_cap_db_barrier(const uint8_t *name, uint64_t len) {
    char *s = dup_cstr(name, len);
    if (!s) return (uint32_t)SLIME_DB_ERR_INVALID_SQL;
    int rc = slime_store_v1_barrier(s_barrier_conn, 0u, s);
    free(s);
    return (uint32_t)rc;
}
#endif
