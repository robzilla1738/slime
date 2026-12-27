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

int main(int argc, char **argv) {
    assert(argc == 3);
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
        } else if (!strcmp(argv[2], "fallback")) {
            transaction(conn, "SAVEPOINT s; UPDATE t SET n=22; ROLLBACK TO s; RELEASE s;", false);
            uint64_t tx;
            assert(slime_store_v1_begin_immediate(conn, 0, &tx) == SLIME_DB_OK);
            assert(slime_store_v1_exec_sql(conn, "INSERT INTO t(id,n) VALUES(11,8),(12,3)", 0, NULL) != SLIME_DB_OK);
            assert(slime_store_v1_commit(tx) == SLIME_DB_OK);
        }
        transaction(conn, "SELECT * FROM t; SELECT * FROM copies;", false);
    }
    assert(slime_store_v1_close(conn) == SLIME_DB_OK);
    slime_runtime_record_finish(0);
    return 0;
}
