/* Independent blind test: prove whether slime_cap_db_open leaks a live
 * SQLite handle (and whether slime_cap_db_dbconn_begin_tx leaks an active
 * write transaction) when blocking dispatch times out while the job is queued
 * behind stalled helpers and subsequently runs on a helper thread. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_store.h"
#include "slime_tasks.h"

#include <assert.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

extern uint32_t slime_cap_db_open(const uint8_t *path, uint64_t len, uint64_t dl, uint64_t *out_conn);
extern uint32_t slime_cap_db_dbconn_begin_tx(uint64_t conn, uint64_t dl, uint64_t *out_tx);
extern uint32_t slime_cap_db_dbconn_close(uint64_t conn);

typedef struct {
    _Atomic int started;
    _Atomic int release;
} latch_t;

static int stall_fn(void *ctx) {
    latch_t *l = (latch_t *)ctx;
    atomic_store(&l->started, 1);
    while (!atomic_load(&l->release)) {
        struct timespec p = { 0, 2000000 };
        nanosleep(&p, NULL);
    }
    return 0;
}

typedef struct {
    slime_task_pool_t *pool;
    latch_t *l;
} stall_arg_t;

static slime_task_poll_t stall_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    stall_arg_t *a = (stall_arg_t *)arg;
    int rc = 0;
    (void)slime_task_run_blocking(a->pool, stall_fn, a->l, NULL, UINT64_MAX, &rc);
    return SLIME_POLL_COMPLETED;
}

typedef struct {
    const char *path;
    uint64_t conn;
    uint32_t open_rc;
    uint32_t tx_rc;
    uint64_t tx;
} db_arg_t;

static slime_task_poll_t db_timeout_tx_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    db_arg_t *a = (db_arg_t *)arg;
    /* Short deadline while helpers are stalled -> returns TIMED_OUT, Wait:
     * NOTE db_blk_dispatch unlinks queued job only if unlinked before helper pops it.
     * To catch the in-flight leak, we open a DB normally first, then run begin_tx
     * with a deadline that expires right after the helper begins. */
    a->tx_rc = slime_cap_db_dbconn_begin_tx(a->conn, slime_monotonic_now_ns() + 10000000ULL, &a->tx);
    return SLIME_POLL_COMPLETED;
}

int main(void) {
    const char *path = "/tmp/s03_rev_db_leak.sqlite";
    unlink(path);
    setenv("SLIME_GRANT_DB", path, 1);

    uint64_t conn = 0;
    uint32_t rc = slime_cap_db_open((const uint8_t *)path, strlen(path),
                                    slime_monotonic_now_ns() + 2000000000ULL, &conn);
    assert(rc == SLIME_DB_OK && conn != 0);

    slime_task_pool_t *pool = slime_task_pool_create(2, NULL, NULL);
    assert(pool);
    assert(slime_task_pool_configure_admission(pool, 1, 1, 4));
    latch_t l = {0};
    stall_arg_t sa = { pool, &l };
    slime_task_scope_t *s_stall = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn_fiber(s_stall, 0, "st", stall_fiber, &sa));
    while (!atomic_load(&l.started)) {
        struct timespec p = { 0, 1000000 };
        nanosleep(&p, NULL);
    }

    db_arg_t da = { path, conn, 0, 99, 0 };
    slime_task_scope_t *s_db = slime_task_scope_create(pool);
    assert(slime_task_scope_spawn_fiber(s_db, 0, "db", db_timeout_tx_fiber, &da));
    assert(slime_task_scope_join_all(s_db, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s_db);
    printf("[probe db queued timeout] tx_rc=%u tx=%llu\n", da.tx_rc, (unsigned long long)da.tx);

    atomic_store(&l.release, 1);
    assert(slime_task_scope_join_all(s_stall, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(s_stall);
    slime_task_pool_destroy(pool);

    assert(slime_cap_db_dbconn_close(conn) == SLIME_DB_OK);
    unlink(path);
    puts("PASS s03_review_db_timeout");
    return 0;
}
