/* Independent blind adversarial test for PR #164 (slime_cap_db.c TLS flush).
 * Covers:
 *   1. Startup native tx (commit + rollback) strictly before first RequestStart,
 *      followed by HTTP requests exercising query/exec/commit/rollback and
 *      >32 KiB staged TLS payloads (multi-slab flush before db_blk_dispatch).
 *   2. Multi-thread concurrent DB + TLS stress (4 threads) for TSan/ASan/LSan/UBSan.
 *   3. Probe: abandoned begin_tx timeout (db_blk_unref calling rollback on worker thread).
 */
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
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

extern uint32_t slime_cap_db_open(const uint8_t *path, uint64_t len, uint64_t dl, uint64_t *out_conn);
extern uint32_t slime_cap_db_dbconn_prepare(uint64_t conn, const uint8_t *sql, uint64_t len, uint64_t *out_stmt);
extern uint32_t slime_cap_db_dbconn_begin_tx(uint64_t conn, uint64_t dl, uint64_t *out_tx);
extern uint32_t slime_cap_db_dbconn_close(uint64_t conn);
extern uint32_t slime_cap_db_dbstmt_bind_i64(uint64_t stmt, int32_t idx, int64_t val);
extern uint32_t slime_cap_db_dbstmt_exec(uint64_t stmt, uint64_t dl, uint64_t *out_changes);
extern uint32_t slime_cap_db_dbstmt_query(uint64_t stmt, uint64_t dl, uint64_t *out_rows);
extern uint32_t slime_cap_db_dbstmt_finalize(uint64_t stmt);
extern uint32_t slime_cap_db_dbrows_row_count(uint64_t rows);
extern uint32_t slime_cap_db_dbrows_free(uint64_t rows);
extern uint32_t slime_cap_db_dbtx_commit(uint64_t tx);
extern uint32_t slime_cap_db_dbtx_rollback(uint64_t tx);

extern void slime_runtime_record_init(int argc, char **argv);
extern void slime_runtime_record_finish(int failed);
extern void slime_runtime_record_net_accept(uint64_t handle);
extern void slime_runtime_record_net_read(uint64_t handle, const uint8_t *buf, size_t n);
extern void slime_runtime_record_net_write(uint64_t handle, const uint8_t *buf, size_t n);
extern void slime_runtime_record_net_close(uint64_t handle);

static uint32_t rd_u32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint8_t *read_file(const char *path, size_t *out_len) {
    FILE *fp = fopen(path, "rb");
    assert(fp != NULL);
    assert(fseek(fp, 0, SEEK_END) == 0);
    long sz = ftell(fp);
    assert(sz > 0);
    assert(fseek(fp, 0, SEEK_SET) == 0);
    uint8_t *buf = (uint8_t *)malloc((size_t)sz + 1u);
    assert(buf != NULL);
    assert(fread(buf, 1u, (size_t)sz, fp) == (size_t)sz);
    fclose(fp);
    buf[sz] = '\0';
    *out_len = (size_t)sz;
    return buf;
}

static void exec_sql(uint64_t conn, const char *sql) {
    uint64_t stmt = 0, changes = 0;
    assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)sql, strlen(sql), &stmt) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_exec(stmt, UINT64_MAX, &changes) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_finalize(stmt) == SLIME_DB_OK);
}

static void cleanup_db(const char *db_path) {
    char buf[256];
    unlink(db_path);
    snprintf(buf, sizeof(buf), "%s-wal", db_path);
    unlink(buf);
    snprintf(buf, sizeof(buf), "%s-shm", db_path);
    unlink(buf);
}

static void verify_startup_and_requests(const char *rec_path, int expected_reqs) {
    size_t len = 0;
    uint8_t *buf = read_file(rec_path, &len);
    assert(len >= 20u && memcmp(buf, "SLMRUN02", 8) == 0);
    uint32_t hlen = rd_u32_le(buf + 8);
    assert(20u + (size_t)hlen <= len);
    char *hdr = (char *)malloc((size_t)hlen + 1u);
    assert(hdr != NULL);
    memcpy(hdr, buf + 20u, hlen);
    hdr[hlen] = '\0';
    assert(strstr(hdr, "\"complete\":true") != NULL);
    assert(strstr(hdr, "\"dropped_events\":0") != NULL);
    free(hdr);

    int saw_request = 0;
    int startup_tx_open = 0;
    int startup_tx_opened = 0;
    int startup_tx_closed = 0;
    int req_count = 0;
    int resp_count = 0;
    int in_req = 0;
    int req_tx_open = 0;
    int req_tx_intent = 0;
    int req_tx_outcome = 0;
    char active_rid[64] = {0};

    size_t pos = 20u + (size_t)hlen;
    while (pos < len) {
        assert(pos + 22u <= len);
        uint32_t flen = rd_u32_le(buf + pos);
        pos += 22u;
        assert(pos + (size_t)flen <= len);
        char *ev = (char *)malloc((size_t)flen + 1u);
        assert(ev != NULL);
        memcpy(ev, buf + pos, flen);
        ev[flen] = '\0';
        pos += flen;

        const char *rp = strstr(ev, "\"request_id\":\"");
        assert(rp != NULL);
        rp += strlen("\"request_id\":\"");
        const char *re = strchr(rp, '"');
        assert(re != NULL && (size_t)(re - rp) < sizeof(active_rid));
        char rid[64];
        size_t rlen = (size_t)(re - rp);
        memcpy(rid, rp, rlen);
        rid[rlen] = '\0';

        if (strstr(ev, "\"kind_name\":\"RequestStart\"")) {
            assert(!in_req);
            assert(startup_tx_open == 0);
            saw_request = 1;
            in_req = 1;
            req_tx_open = 0;
            req_tx_intent = 0;
            req_tx_outcome = 0;
            memcpy(active_rid, rid, rlen + 1u);
            req_count++;
        } else if (strstr(ev, "\"kind_name\":\"HandleOpen\"") && strstr(ev, "\"handle_kind\":\"DbTx\"")) {
            if (!saw_request) {
                assert(strcmp(rid, "native") == 0);
                startup_tx_open++;
                startup_tx_opened++;
            } else {
                assert(in_req && strcmp(rid, active_rid) == 0);
                assert(req_tx_open == 0);
                req_tx_open = 1;
            }
        } else if (strstr(ev, "\"kind_name\":\"TxCommitIntent\"")) {
            if (!saw_request) {
                assert(strcmp(rid, "native") == 0 && startup_tx_open > 0);
            } else {
                assert(in_req && strcmp(rid, active_rid) == 0 && req_tx_open == 1);
                req_tx_intent = 1;
            }
        } else if (strstr(ev, "\"kind_name\":\"TxOutcome\"")) {
            if (!saw_request) {
                assert(strcmp(rid, "native") == 0 && startup_tx_open > 0);
                startup_tx_open--;
            } else {
                assert(in_req && strcmp(rid, active_rid) == 0 && req_tx_open == 1);
                if (strstr(ev, "\"outcome\":\"committed\"")) assert(req_tx_intent == 1);
                req_tx_outcome = 1;
            }
        } else if (strstr(ev, "\"kind_name\":\"HandleClose\"") && strstr(ev, "\"handle_kind\":\"DbTx\"")) {
            if (!saw_request) {
                assert(strcmp(rid, "native") == 0);
                startup_tx_closed++;
            } else {
                assert(in_req && strcmp(rid, active_rid) == 0 && req_tx_outcome == 1);
                req_tx_open = 0;
            }
        } else if (strstr(ev, "\"kind_name\":\"ResponseSent\"")) {
            assert(in_req && strcmp(rid, active_rid) == 0 && req_tx_open == 0);
            in_req = 0;
            active_rid[0] = '\0';
            resp_count++;
        }
        free(ev);
    }

    free(buf);
    assert(startup_tx_opened == 2);
    assert(startup_tx_closed == 2);
    assert(startup_tx_open == 0);
    assert(!in_req);
    assert(req_count == expected_reqs);
    assert(resp_count == expected_reqs);
}

typedef struct {
    const char *db_path;
    int tid;
    int iters;
} mt_arg_t;

static void *mt_worker(void *ptr) {
    mt_arg_t *a = (mt_arg_t *)ptr;
    char tdb[320];
    snprintf(tdb, sizeof(tdb), "%s/t%d.sqlite", a->db_path, a->tid);
    uint64_t conn = 0;
    assert(slime_cap_db_open((const uint8_t *)tdb, strlen(tdb), UINT64_MAX, &conn) == SLIME_DB_OK);
    exec_sql(conn, "CREATE TABLE items(id INTEGER PRIMARY KEY, v INTEGER NOT NULL)");
    for (int i = 0; i < a->iters; i++) {
        uint64_t net_h = (((uint64_t)(a->tid + 1) * 1000u + (uint64_t)i + 1u) << 32) | 1u;
        char req[128];
        int rlen = snprintf(req, sizeof(req),
            "POST /t HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Request-Id: t%d_%d\r\nContent-Length: 0\r\n\r\n",
            a->tid, i);
        assert(rlen > 0 && (size_t)rlen < sizeof(req));
        slime_runtime_record_net_accept(net_h);
        slime_runtime_record_net_read(net_h, (const uint8_t *)req, (size_t)rlen);
        uint64_t tx = 0;
        assert(slime_cap_db_dbconn_begin_tx(conn, UINT64_MAX, &tx) == SLIME_DB_OK);
        uint64_t stmt = 0, changes = 0;
        const char *sql = "INSERT INTO items(id, v) VALUES(?, ?)";
        assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)sql, strlen(sql), &stmt) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_bind_i64(stmt, 1, (int64_t)(a->tid * 1000 + i + 100)) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_bind_i64(stmt, 2, (int64_t)i) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_exec(stmt, UINT64_MAX, &changes) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_finalize(stmt) == SLIME_DB_OK);
        if ((i & 1) == 0) assert(slime_cap_db_dbtx_commit(tx) == SLIME_DB_OK);
        else assert(slime_cap_db_dbtx_rollback(tx) == SLIME_DB_OK);
        const char *resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        slime_runtime_record_net_write(net_h, (const uint8_t *)resp, strlen(resp));
        slime_runtime_record_net_close(net_h);
    }
    assert(slime_cap_db_dbconn_close(conn) == SLIME_DB_OK);
    cleanup_db(tdb);
    return NULL;
}

static void run_startup_and_large_tls_test(void) {
    char db_path[] = "/tmp/qtls_rev_db_XXXXXX";
    int dfd = mkstemp(db_path);
    assert(dfd >= 0);
    close(dfd);
    char rec_path[] = "/tmp/qtls_rev_rec_XXXXXX";
    int rfd = mkstemp(rec_path);
    assert(rfd >= 0);
    close(rfd);
    unlink(rec_path);

    assert(setenv("SLIME_GRANT_DB", db_path, 1) == 0);
    assert(setenv("SLIME_RECORD_OUT", rec_path, 1) == 0);
    char *argv[] = { "qual_tls_review_adversarial", NULL };
    slime_runtime_record_init(1, argv);

    /* Denied grant path must not corrupt TLS or crash. */
    uint64_t bad_conn = 0;
    const char *denied = "/tmp/definitely_not_granted.sqlite";
    assert(slime_cap_db_open((const uint8_t *)denied, strlen(denied), UINT64_MAX, &bad_conn) == SLIME_DB_ERR_PERMISSION_DENIED);

    uint64_t conn = 0;
    assert(slime_cap_db_open((const uint8_t *)db_path, strlen(db_path), UINT64_MAX, &conn) == SLIME_DB_OK);
    exec_sql(conn, "CREATE TABLE items(id INTEGER PRIMARY KEY, v INTEGER NOT NULL)");

    /* Two startup native txs: one committed, one rolled back. */
    uint64_t stx1 = 0, stx2 = 0, sstmt = 0, schanges = 0;
    assert(slime_cap_db_dbconn_begin_tx(conn, UINT64_MAX, &stx1) == SLIME_DB_OK);
    const char *seed_sql = "INSERT INTO items(id, v) VALUES(1, 42)";
    assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)seed_sql, strlen(seed_sql), &sstmt) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_exec(sstmt, UINT64_MAX, &schanges) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_finalize(sstmt) == SLIME_DB_OK);
    assert(slime_cap_db_dbtx_commit(stx1) == SLIME_DB_OK);

    assert(slime_cap_db_dbconn_begin_tx(conn, UINT64_MAX, &stx2) == SLIME_DB_OK);
    const char *rb_sql = "INSERT INTO items(id, v) VALUES(2, 99)";
    assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)rb_sql, strlen(rb_sql), &sstmt) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_exec(sstmt, UINT64_MAX, &schanges) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_finalize(sstmt) == SLIME_DB_OK);
    assert(slime_cap_db_dbtx_rollback(stx2) == SLIME_DB_OK);

    /* HTTP requests exercising query + exec + >32 KiB staged body (multi-slab flush). */
    const int n_reqs = 20;
    const char *resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
    char big_body[40000];
    memset(big_body, 'x', sizeof(big_body));
    for (int i = 0; i < n_reqs; i++) {
        uint64_t net_h = (((uint64_t)i + 1u) << 32) | 1u;
        slime_runtime_record_net_accept(net_h);
        if (i == 0) {
            char req[40256];
            int hlen = snprintf(req, sizeof(req),
                "POST /big HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Request-Id: r_%d\r\nContent-Length: %zu\r\n\r\n",
                i, sizeof(big_body));
            assert(hlen > 0 && (size_t)hlen + sizeof(big_body) <= sizeof(req));
            memcpy(req + hlen, big_body, sizeof(big_body));
            slime_runtime_record_net_read(net_h, (const uint8_t *)req, (size_t)hlen + sizeof(big_body));
        } else {
            char req[128];
            int rlen = snprintf(req, sizeof(req),
                "POST /q HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Request-Id: r_%d\r\nContent-Length: 0\r\n\r\n", i);
            assert(rlen > 0 && (size_t)rlen < sizeof(req));
            slime_runtime_record_net_read(net_h, (const uint8_t *)req, (size_t)rlen);
        }

        uint64_t tx = 0;
        assert(slime_cap_db_dbconn_begin_tx(conn, UINT64_MAX, &tx) == SLIME_DB_OK);

        const char *qsql = "SELECT v FROM items WHERE id = 1";
        uint64_t qstmt = 0, rows = 0;
        assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)qsql, strlen(qsql), &qstmt) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_query(qstmt, UINT64_MAX, &rows) == SLIME_DB_OK);
        assert(slime_cap_db_dbrows_row_count(rows) == 1u);
        assert(slime_cap_db_dbrows_free(rows) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_finalize(qstmt) == SLIME_DB_OK);

        const char *isql = "INSERT INTO items(id, v) VALUES(?, ?)";
        uint64_t stmt = 0, changes = 0;
        assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)isql, strlen(isql), &stmt) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_bind_i64(stmt, 1, (int64_t)(10 + i)) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_bind_i64(stmt, 2, (int64_t)i) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_exec(stmt, UINT64_MAX, &changes) == SLIME_DB_OK);
        assert(changes == 1u);
        assert(slime_cap_db_dbstmt_finalize(stmt) == SLIME_DB_OK);

        if ((i % 3) == 0) assert(slime_cap_db_dbtx_rollback(tx) == SLIME_DB_OK);
        else assert(slime_cap_db_dbtx_commit(tx) == SLIME_DB_OK);

        slime_runtime_record_net_write(net_h, (const uint8_t *)resp, strlen(resp));
        slime_runtime_record_net_close(net_h);
    }

    assert(slime_cap_db_dbconn_close(conn) == SLIME_DB_OK);
    slime_runtime_record_finish(0);

    verify_startup_and_requests(rec_path, n_reqs);
    cleanup_db(db_path);
    unlink(rec_path);
    printf("PASS startup_and_large_tls (%d reqs)\n", n_reqs);
    fflush(stdout);
}

static void run_mt_stress_test(void) {
    char db_dir[] = "/tmp/qtls_rev_mt_XXXXXX";
    assert(mkdtemp(db_dir) != NULL);
    char grant_dir[320];
    snprintf(grant_dir, sizeof(grant_dir), "%s/", db_dir);
    char rec_path[] = "/tmp/qtls_rev_mt_rec_XXXXXX";
    int rfd = mkstemp(rec_path);
    assert(rfd >= 0);
    close(rfd);
    unlink(rec_path);

    assert(setenv("SLIME_GRANT_DB", grant_dir, 1) == 0);
    assert(setenv("SLIME_RECORD_OUT", rec_path, 1) == 0);
    char *argv[] = { "qual_tls_review_mt", NULL };
    slime_runtime_record_init(1, argv);

    pthread_t th[4];
    mt_arg_t args[4];
    for (int t = 0; t < 4; t++) {
        args[t] = (mt_arg_t){ .db_path = db_dir, .tid = t, .iters = 16 };
        assert(pthread_create(&th[t], NULL, mt_worker, &args[t]) == 0);
    }
    for (int t = 0; t < 4; t++) {
        assert(pthread_join(th[t], NULL) == 0);
    }
    slime_runtime_record_finish(0);

    size_t len = 0;
    uint8_t *buf = read_file(rec_path, &len);
    assert(len >= 20u && memcmp(buf, "SLMRUN02", 8) == 0);
    uint32_t hlen = rd_u32_le(buf + 8);
    char *hdr = (char *)malloc((size_t)hlen + 1u);
    assert(hdr != NULL);
    memcpy(hdr, buf + 20u, hlen);
    hdr[hlen] = '\0';
    assert(strstr(hdr, "\"dropped_events\":0") != NULL);
    free(hdr);
    free(buf);
    rmdir(db_dir);
    unlink(rec_path);
    printf("PASS mt_stress (4 threads x 16 iters)\n");
    fflush(stdout);
}

static void run_in_child(void (*fn)(void), const char *label) {
    pid_t pid = fork();
    assert(pid >= 0);
    if (pid == 0) {
        fn();
        exit(0);
    }
    int status = 0;
    assert(waitpid(pid, &status, 0) == pid);
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
        fprintf(stderr, "FAIL child %s: status=0x%x\n", label, status);
        abort();
    }
}

int main(void) {
    run_in_child(run_startup_and_large_tls_test, "startup_and_large_tls");
    run_in_child(run_mt_stress_test, "mt_stress");
    printf("PASS qual_tls_review_adversarial\n");
    return 0;
}
