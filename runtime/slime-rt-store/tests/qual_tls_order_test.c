/* Regression test: caller TLS must flush before db_blk_dispatch() hands work
 * to a worker thread so RequestStart always precedes HandleOpen(DbTx) and
 * causal order RequestStart < HandleOpen(DbTx) < TxCommitIntent < TxOutcome
 * < ResponseSent holds across threads with zero "native" misattribution. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_store.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

extern uint32_t slime_cap_db_open(const uint8_t *path, uint64_t len, uint64_t dl, uint64_t *out_conn);
extern uint32_t slime_cap_db_dbconn_prepare(uint64_t conn, const uint8_t *sql, uint64_t len, uint64_t *out_stmt);
extern uint32_t slime_cap_db_dbconn_begin_tx(uint64_t conn, uint64_t dl, uint64_t *out_tx);
extern uint32_t slime_cap_db_dbconn_close(uint64_t conn);
extern uint32_t slime_cap_db_dbstmt_bind_i64(uint64_t stmt, int32_t idx, int64_t val);
extern uint32_t slime_cap_db_dbstmt_exec(uint64_t stmt, uint64_t dl, uint64_t *out_changes);
extern uint32_t slime_cap_db_dbstmt_finalize(uint64_t stmt);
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

static void exec_checked(uint64_t conn, const char *sql) {
    uint64_t stmt = 0;
    uint64_t changes = 0;
    assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)sql, strlen(sql), &stmt) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_exec(stmt, UINT64_MAX, &changes) == SLIME_DB_OK);
    assert(slime_cap_db_dbstmt_finalize(stmt) == SLIME_DB_OK);
}

enum {
    PHASE_IDLE = 0,
    PHASE_REQ = 1,
    PHASE_TX_OPEN = 2,
    PHASE_INTENT = 3,
    PHASE_OUTCOME = 4,
};

static void verify_archive(const char *rec_path, int expected_commits, int expected_rollbacks) {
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

    int phase = PHASE_IDLE;
    int req_count = 0;
    int tx_open_count = 0;
    int tx_close_count = 0;
    int intent_count = 0;
    int commit_outcomes = 0;
    int rollback_outcomes = 0;
    int resp_count = 0;
    int stmt_open_in_req = 0;
    int stmt_close_in_req = 0;
    int saw_cap_after_stmt_open = 0;
    int saw_intent_after_stmt_close = 0;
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

        const char *rid_pos = strstr(ev, "\"request_id\":\"");
        assert(rid_pos != NULL);
        rid_pos += strlen("\"request_id\":\"");
        const char *rid_end = strchr(rid_pos, '"');
        assert(rid_end != NULL && (size_t)(rid_end - rid_pos) < sizeof(active_rid));
        char rid[64];
        size_t rlen = (size_t)(rid_end - rid_pos);
        memcpy(rid, rid_pos, rlen);
        rid[rlen] = '\0';

        if (strstr(ev, "\"kind_name\":\"RequestStart\"")) {
            assert(phase == PHASE_IDLE);
            assert(strncmp(rid, "req_", 4) == 0);
            memcpy(active_rid, rid, rlen + 1u);
            phase = PHASE_REQ;
            stmt_open_in_req = 0;
            stmt_close_in_req = 0;
            req_count++;
        } else if (strstr(ev, "\"kind_name\":\"HandleOpen\"") && strstr(ev, "\"handle_kind\":\"DbTx\"")) {
            if (phase != PHASE_REQ || strcmp(rid, active_rid) != 0) {
                fprintf(stderr, "FAIL: HandleOpen(DbTx) out of order: phase=%d rid=%s active=%s ev=%s\n",
                        phase, rid, active_rid, ev);
                abort();
            }
            phase = PHASE_TX_OPEN;
            tx_open_count++;
        } else if (strstr(ev, "\"kind_name\":\"HandleOpen\"") && strstr(ev, "\"handle_kind\":\"DbStmt\"")) {
            if (phase == PHASE_TX_OPEN) {
                assert(strcmp(rid, active_rid) == 0);
                stmt_open_in_req = 1;
            }
        } else if (strstr(ev, "\"kind_name\":\"CapCall\"")) {
            if (phase == PHASE_TX_OPEN && stmt_open_in_req) {
                assert(strcmp(rid, active_rid) == 0);
                saw_cap_after_stmt_open = 1;
            }
        } else if (strstr(ev, "\"kind_name\":\"HandleClose\"") && strstr(ev, "\"handle_kind\":\"DbStmt\"")) {
            if (phase == PHASE_TX_OPEN && stmt_open_in_req) {
                assert(strcmp(rid, active_rid) == 0);
                stmt_close_in_req = 1;
            }
        } else if (strstr(ev, "\"kind_name\":\"TxCommitIntent\"")) {
            assert(phase == PHASE_TX_OPEN);
            assert(strcmp(rid, active_rid) == 0);
            if (stmt_close_in_req) saw_intent_after_stmt_close = 1;
            phase = PHASE_INTENT;
            intent_count++;
        } else if (strstr(ev, "\"kind_name\":\"TxOutcome\"")) {
            assert(strcmp(rid, active_rid) == 0);
            if (strstr(ev, "\"outcome\":\"committed\"")) {
                assert(phase == PHASE_INTENT);
                commit_outcomes++;
            } else if (strstr(ev, "\"outcome\":\"rolled_back\"")) {
                assert(phase == PHASE_TX_OPEN);
                rollback_outcomes++;
            } else {
                fprintf(stderr, "FAIL: unexpected TxOutcome: %s\n", ev);
                abort();
            }
            phase = PHASE_OUTCOME;
        } else if (strstr(ev, "\"kind_name\":\"HandleClose\"") && strstr(ev, "\"handle_kind\":\"DbTx\"")) {
            assert(phase == PHASE_OUTCOME);
            assert(strcmp(rid, active_rid) == 0);
            tx_close_count++;
        } else if (strstr(ev, "\"kind_name\":\"ResponseSent\"")) {
            assert(phase == PHASE_OUTCOME);
            assert(strcmp(rid, active_rid) == 0);
            phase = PHASE_IDLE;
            active_rid[0] = '\0';
            resp_count++;
        }
        free(ev);
    }

    free(buf);
    int total = expected_commits + expected_rollbacks;
    assert(phase == PHASE_IDLE);
    assert(req_count == total);
    assert(resp_count == total);
    assert(tx_open_count == total);
    assert(tx_close_count == total);
    assert(intent_count == expected_commits);
    assert(commit_outcomes == expected_commits);
    assert(rollback_outcomes == expected_rollbacks);
    assert(saw_cap_after_stmt_open);
    assert(saw_intent_after_stmt_close);
}

int main(void) {
    char db_path[] = "/tmp/qual_tls_order_XXXXXX";
    int dfd = mkstemp(db_path);
    assert(dfd >= 0);
    close(dfd);
    char rec_path[] = "/tmp/qual_tls_rec_XXXXXX";
    int rfd = mkstemp(rec_path);
    assert(rfd >= 0);
    close(rfd);
    unlink(rec_path);

    assert(setenv("SLIME_GRANT_DB", db_path, 1) == 0);
    assert(setenv("SLIME_RECORD_OUT", rec_path, 1) == 0);
    char *argv[] = { "qual_tls_order_test", NULL };
    slime_runtime_record_init(1, argv);

    uint64_t conn = 0;
    assert(slime_cap_db_open((const uint8_t *)db_path, strlen(db_path), UINT64_MAX, &conn) == SLIME_DB_OK);
    exec_checked(conn, "CREATE TABLE items(id INTEGER PRIMARY KEY, v INTEGER NOT NULL)");

    const int n_commit = 32;
    const int n_rollback = 8;
    const char *resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
    for (int i = 0; i < n_commit + n_rollback; i++) {
        uint64_t net_h = (((uint64_t)i + 1u) << 32) | 1u;
        char req[128];
        int rlen = snprintf(req, sizeof(req),
            "POST /reserve HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Request-Id: req_%d\r\nContent-Length: 0\r\n\r\n", i);
        assert(rlen > 0 && (size_t)rlen < sizeof(req));

        /* Both accept and RequestStart stay staged in caller TLS until begin_tx dispatches. */
        slime_runtime_record_net_accept(net_h);
        slime_runtime_record_net_read(net_h, (const uint8_t *)req, (size_t)rlen);

        uint64_t tx = 0;
        assert(slime_cap_db_dbconn_begin_tx(conn, UINT64_MAX, &tx) == SLIME_DB_OK);

        const char *sql = "INSERT INTO items(id, v) VALUES(?, ?)";
        uint64_t stmt = 0;
        uint64_t changes = 0;
        assert(slime_cap_db_dbconn_prepare(conn, (const uint8_t *)sql, strlen(sql), &stmt) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_bind_i64(stmt, 1, (int64_t)i + 1) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_bind_i64(stmt, 2, (int64_t)(i * 10)) == SLIME_DB_OK);
        assert(slime_cap_db_dbstmt_exec(stmt, UINT64_MAX, &changes) == SLIME_DB_OK);
        assert(changes == 1u);
        assert(slime_cap_db_dbstmt_finalize(stmt) == SLIME_DB_OK);

        if (i < n_commit) {
            assert(slime_cap_db_dbtx_commit(tx) == SLIME_DB_OK);
        } else {
            assert(slime_cap_db_dbtx_rollback(tx) == SLIME_DB_OK);
        }

        slime_runtime_record_net_write(net_h, (const uint8_t *)resp, strlen(resp));
        slime_runtime_record_net_close(net_h);
    }

    assert(slime_cap_db_dbconn_close(conn) == SLIME_DB_OK);
    slime_runtime_record_finish(0);

    verify_archive(rec_path, n_commit, n_rollback);

    unlink(db_path);
    char wal_path[128], shm_path[128];
    snprintf(wal_path, sizeof(wal_path), "%s-wal", db_path);
    snprintf(shm_path, sizeof(shm_path), "%s-shm", db_path);
    unlink(wal_path);
    unlink(shm_path);
    unlink(rec_path);
    printf("PASS qual_tls_order_test (%d commits, %d rollbacks)\n", n_commit, n_rollback);
    return 0;
}
