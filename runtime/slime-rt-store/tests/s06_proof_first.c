/* S06 proof-first tests for runtime/slime-rt-store.
 *
 * Build with:
 *   cc -std=c11 -O2 -Wall -Wextra -Werror -DSLIME_STORE_RECORDING -DSLIME_STORE_FAULT_INJECT \
 *     -Iruntime/slime-rt-store runtime/slime-rt-store/tests/s06_proof_first.c \
 *     runtime/slime-rt-store/slime_store.c -lsqlite3 -lpthread -o /tmp/s06_proof_c
 *
 * Control: normal transaction emits prestate + commit intent + committed outcome.
 * Proofs:
 *   1. SLIME_STORE_EV_TX_COMMIT_INTENT header preserves actual PRAGMA user_version (42), not 0.
 *   2. SLIME_STORE_EV_TX_COMMIT_INTENT header preserves updated schema_version after DDL in tx.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_store.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef struct {
    bool saw_intent;
    uint64_t intent_schema;
    uint64_t intent_user;
    bool saw_outcome;
    uint8_t outcome;
} rec_state_t;

static void on_event(void *ctx, const slime_store_record_event_t *ev) {
    rec_state_t *st = (rec_state_t *)ctx;
    if (ev->event_kind == SLIME_STORE_EV_TX_COMMIT_INTENT) {
        st->saw_intent = true;
        st->intent_schema = ev->schema_version;
        st->intent_user = ev->user_version;
    } else if (ev->event_kind == SLIME_STORE_EV_TX_OUTCOME) {
        st->saw_outcome = true;
        st->outcome = ev->outcome;
    }
}

int main(void) {
    slime_store_handle_t conn = 0;
    assert(slime_store_v1_open(":memory:", 0, &conn) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "CREATE TABLE items (id INTEGER PRIMARY KEY, v TEXT);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "PRAGMA user_version = 42;", 0, NULL) == SLIME_DB_OK);

    rec_state_t rec = {0};
    assert(slime_store_v1_set_recorder(conn, on_event, &rec, 0) == SLIME_DB_OK);

    /* Control + Proof 1: insert into items under user_version=42. */
    slime_store_handle_t tx = 0;
    slime_store_handle_t stmt = 0;
    assert(slime_store_v1_prepare(conn, "INSERT INTO items(id, v) VALUES(?, ?);", &stmt) == SLIME_DB_OK);
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_bind_i64(stmt, 1, 1) == SLIME_DB_OK);
    assert(slime_store_v1_bind_text(stmt, 2, "ok", 2) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(stmt, 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);

    assert(rec.saw_intent);
    assert(rec.saw_outcome && rec.outcome == SLIME_DB_OUTCOME_COMMITTED);
    puts("CONTROL PASS: commit intent + committed outcome observed");

    int failures = 0;
    if (rec.intent_user != 42ULL) {
        printf("FAIL proof 1: TX_COMMIT_INTENT user_version=%llu expected=42\n",
               (unsigned long long)rec.intent_user);
        failures++;
    } else {
        puts("PASS proof 1: TX_COMMIT_INTENT preserves user_version=42");
    }

    /* Proof 2: DDL inside transaction changes schema_version; commit intent header must reflect it. */
    uint64_t schema_before = 0;
    assert(slime_store_v1_schema_version(conn, &schema_before) == SLIME_DB_OK);
    memset(&rec, 0, sizeof(rec));
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    assert(slime_store_v1_exec_sql(conn, "CREATE TABLE extra (id INTEGER PRIMARY KEY);", 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_prepare(conn, "INSERT INTO items(id, v) VALUES(2, 'ddl');", &stmt) == SLIME_DB_OK);
    assert(slime_store_v1_stmt_exec(stmt, 0, NULL) == SLIME_DB_OK);
    assert(slime_store_v1_finalize(stmt) == SLIME_DB_OK);
    assert(slime_store_v1_commit(tx) == SLIME_DB_OK);

    uint64_t schema_after = 0;
    assert(slime_store_v1_schema_version(conn, &schema_after) == SLIME_DB_OK);
    assert(schema_after > schema_before);
    if (rec.intent_schema != schema_after) {
        printf("FAIL proof 2: TX_COMMIT_INTENT schema_version=%llu expected=%llu (before=%llu)\n",
               (unsigned long long)rec.intent_schema,
               (unsigned long long)schema_after,
               (unsigned long long)schema_before);
        failures++;
    } else {
        puts("PASS proof 2: TX_COMMIT_INTENT reflects updated schema_version after DDL");
    }

    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    return failures == 0 ? 0 : 1;
}
