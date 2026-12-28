/* Drive the public store and the actual native recorder in the same process. */
#include "slime_store.h"
#include <assert.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>

void slime_runtime_record_init(int, char **);
void slime_runtime_record_attach_db(uint64_t);
void slime_runtime_record_finish(int);

static void execute(uint64_t conn, const char *sql) {
    assert(slime_store_v1_exec_sql(conn, sql, 0, NULL) == SLIME_DB_OK);
}

static void transaction(uint64_t conn, const char *sql, bool rollback) {
    uint64_t tx;
    assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
    execute(conn, sql);
    assert((rollback ? slime_store_v1_rollback(tx) : slime_store_v1_commit(tx)) == SLIME_DB_OK);
}

static int record_edges(int argc, char **argv) {
    uint64_t a, b;
    assert(slime_store_v1_open(argv[1], 0, &a) == SLIME_DB_OK);
    execute(a, "CREATE TABLE keys(k BLOB,n INTEGER);"
               "INSERT INTO keys(rowid,k,n) VALUES(-5,x'01',1),(12,x'ff',2);"
               "CREATE TABLE totals(id INTEGER PRIMARY KEY);"
               "CREATE TABLE fallback(id TEXT PRIMARY KEY) WITHOUT ROWID;"
               "INSERT INTO fallback VALUES('last')");
    assert(slime_store_v1_open(argv[1], 0, &b) == SLIME_DB_OK);
    slime_runtime_record_init(argc, argv);
    slime_runtime_record_attach_db(a);
    slime_runtime_record_attach_db(b);
    /* Commit on the smaller handle last. Both connections have a fresh
     * baseline when first used and the handle order cannot imply recency. */
    const uint64_t first = a > b ? a : b;
    const uint64_t second = a > b ? b : a;
    transaction(first, "INSERT INTO totals VALUES(1)", false);
    transaction(second, "INSERT INTO totals VALUES(2)", false);
    transaction(second, "UPDATE keys SET n=7 WHERE rowid=12", false);
    transaction(second, "INSERT INTO keys(rowid,k,n) VALUES(31,x'03',3);"
                        "DELETE FROM keys WHERE rowid=-5", false);
    transaction(second, "DELETE FROM fallback", true);
    transaction(second, "DELETE FROM fallback", false);
    assert(slime_store_v1_close(a) == SLIME_DB_OK);
    assert(slime_store_v1_close(b) == SLIME_DB_OK);
    slime_runtime_record_finish(0);
    return 0;
}

int main(int argc, char **argv) {
    assert(argc == 3);
    if (!strcmp(argv[2], "edges")) return record_edges(argc, argv);
    uint64_t conn;
    assert(slime_store_v1_open(argv[1], 0, &conn) == SLIME_DB_OK);
    if (!strcmp(argv[2], "writer")) {
        execute(conn, "UPDATE t SET n=99");
    } else {
        execute(conn, "CREATE TABLE t(id INTEGER PRIMARY KEY, n INTEGER UNIQUE, s TEXT, r REAL, b BLOB);"
                      "INSERT INTO t VALUES(-7,1,'original',1.25,x'00ff');"
                      "CREATE TABLE copies(id INTEGER PRIMARY KEY, n INTEGER);"
                      "CREATE TRIGGER copy AFTER INSERT ON t BEGIN INSERT INTO copies VALUES(new.id,new.n); END;");
        slime_runtime_record_init(argc, argv);
        slime_runtime_record_attach_db(conn);
        /* No data statement in either transaction. Only the committed
         * schema cookie can be reused by the following BEGIN. */
        for (int i = 0; i < 2; ++i) {
            uint64_t tx, statement;
            assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
            assert(slime_store_v1_prepare(conn, "CREATE TABLE extra(id INTEGER)", &statement) == SLIME_DB_OK);
            assert(slime_store_v1_stmt_exec(statement, 0, NULL) == SLIME_DB_OK);
            assert(slime_store_v1_finalize(statement) == SLIME_DB_OK);
            assert((i ? slime_store_v1_commit(tx) : slime_store_v1_rollback(tx)) == SLIME_DB_OK);
        }
        transaction(conn, "UPDATE t SET n=3 WHERE id=-7; INSERT INTO t VALUES(5,4,NULL,2.75,x'');", false);
        transaction(conn, "DELETE FROM t; INSERT INTO t VALUES(8,6,'undone',1.0,x'01');", true);
        transaction(conn, "UPDATE t SET id=9, s='moved' WHERE id=-7; DELETE FROM t WHERE id=5;", false);
        if (!strcmp(argv[2], "external")) {
            /* The parent starts an independent SQLite writer while we wait. */
            puts("ready");
            fflush(stdout);
            assert(getchar() == 'x');
        } else if (!strcmp(argv[2], "ddl")) {
            execute(conn, "DROP TABLE t; CREATE TABLE t(id INTEGER PRIMARY KEY, n INTEGER)");
        } else if (!strcmp(argv[2], "normal")) {
            execute(conn, "UPDATE t SET n=40 WHERE id=400; PRAGMA user_version;");

            /* W5 batches reuse two prepared controls for all jobs. */
            uint64_t tx, begin, release;
            assert(slime_store_v1_prepare(conn, "SAVEPOINT job", &begin) == SLIME_DB_OK);
            assert(slime_store_v1_prepare(conn, "RELEASE job", &release) == SLIME_DB_OK);
            assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
            for (int job = 0; job < 2; ++job) {
                assert(slime_store_v1_stmt_exec(begin, 0, NULL) == SLIME_DB_OK);
                execute(conn, job ? "UPDATE t SET n=3 WHERE id=9" : "UPDATE t SET n=30 WHERE id=9");
                assert(slime_store_v1_stmt_exec(release, 0, NULL) == SLIME_DB_OK);
            }
            assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
            assert(slime_store_v1_finalize(begin) == SLIME_DB_OK);
            assert(slime_store_v1_finalize(release) == SLIME_DB_OK);
        } else if (!strcmp(argv[2], "fallback")) {
            transaction(conn, "SAVEPOINT s; UPDATE t SET n=22; ROLLBACK TO s; RELEASE s;", false);
            uint64_t tx;
            assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
            assert(slime_store_v1_exec_sql(conn, "INSERT INTO t(id,n) VALUES(11,8),(12,3)", 0, NULL) != SLIME_DB_OK);
            assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
        }
        /* Terminal changes must be visible without another transaction. */
        if (!strcmp(argv[2], "drop")) {
            execute(conn, "DROP TABLE t");
        } else if (!strcmp(argv[2], "update")) {
            execute(conn, "UPDATE t SET n=40");
        } else if (!strcmp(argv[2], "stmt") || !strcmp(argv[2], "query")) {
            uint64_t statement;
            assert(slime_store_v1_prepare(conn, "UPDATE t SET n=40 RETURNING id", &statement) == SLIME_DB_OK);
            if (!strcmp(argv[2], "query")) {
                uint64_t rows;
                assert(slime_store_v1_query_owned(statement, 0, &rows) == SLIME_DB_OK);
                assert(slime_store_v1_rows_free(rows) == SLIME_DB_OK);
            } else {
                assert(slime_store_v1_stmt_exec(statement, 0, NULL) == SLIME_DB_OK);
            }
            assert(slime_store_v1_finalize(statement) == SLIME_DB_OK);
        } else if (!strcmp(argv[2], "cancel") || !strcmp(argv[2], "cleanup")) {
            uint64_t tx, pending;
            assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
            execute(conn, "UPDATE t SET n=40");
            assert(slime_store_v1_prepare(conn, "SELECT n FROM t", &pending) == SLIME_DB_OK);
            if (!strcmp(argv[2], "cleanup")) {
                uint32_t finalized;
                bool rolled_back;
                assert(slime_store_v1_close_cleanup(conn, &finalized, &rolled_back) == SLIME_DB_OK);
                assert(finalized == 1 && rolled_back);
                slime_runtime_record_finish(0);
                return 0;
            }
            assert(slime_store_v1_set_cancelled(conn, true) == SLIME_DB_OK);
            assert(slime_store_v1_commit(tx) == SLIME_DB_ERR_CANCELLED);
            assert(slime_store_v1_set_cancelled(conn, false) == SLIME_DB_OK);
        } else if (!strncmp(argv[2], "fault-", 6)) {
            uint64_t tx;
            assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
            execute(conn, "UPDATE t SET n=40");
            slime_store_fault_kind_t fault = !strcmp(argv[2], "fault-full") ? SLIME_STORE_FAULT_FULL :
                !strcmp(argv[2], "fault-committed") ? SLIME_STORE_FAULT_COMMIT_UNCERTAIN_COMMITTED :
                SLIME_STORE_FAULT_COMMIT_UNCERTAIN_ROLLED_BACK;
            assert(slime_store_v1_set_fault(conn, fault, SLIME_DB_OP_COMMIT, 0, false) == SLIME_DB_OK);
            assert(slime_store_v1_commit(tx) ==
                   (fault == SLIME_STORE_FAULT_FULL ? SLIME_DB_ERR_NO_SPACE : SLIME_DB_ERR_COMMIT_UNCERTAIN));
        } else {
            transaction(conn, "SELECT * FROM t; SELECT * FROM copies;", false);
        }
    }
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    slime_runtime_record_finish(0);
    return 0;
}
