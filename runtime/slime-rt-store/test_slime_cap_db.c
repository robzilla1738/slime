/* Regression tests for slime_cap_db.c embedded-NUL rejection. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_store.h"

#include <assert.h>
#include <stdio.h>
#include <stdlib.h>

extern uint32_t slime_cap_db_open(const uint8_t *path, uint64_t len, uint64_t dl, uint64_t *out_conn);
extern uint32_t slime_cap_db_dbconn_prepare(uint64_t conn, const uint8_t *sql, uint64_t len, uint64_t *out_stmt);
extern uint32_t slime_cap_db_dbconn_close(uint64_t conn);

int main(void) {
    assert(setenv("SLIME_GRANT_DB", ":memory:", 1) == 0);

    uint64_t conn = 0;
    uint64_t stmt = 0;

    const uint8_t bad_path[] = ":memory:\0/etc/passwd";
    assert(slime_cap_db_open(bad_path, sizeof(bad_path) - 1u, UINT64_MAX, &conn) == (uint32_t)SLIME_DB_ERR_INVALID_SQL);
    assert(slime_cap_db_open(NULL, 1u, UINT64_MAX, &conn) == (uint32_t)SLIME_DB_ERR_INVALID_SQL);

    const uint8_t mem_path[] = ":memory:";
    assert(slime_cap_db_open(mem_path, sizeof(mem_path) - 1u, UINT64_MAX, &conn) == (uint32_t)SLIME_DB_OK);

    const uint8_t bad_sql[] = "CREATE TABLE t(x INT)\0DROP TABLE t";
    assert(slime_cap_db_dbconn_prepare(conn, bad_sql, sizeof(bad_sql) - 1u, &stmt) == (uint32_t)SLIME_DB_ERR_INVALID_SQL);
    assert(slime_cap_db_dbconn_prepare(conn, NULL, 1u, &stmt) == (uint32_t)SLIME_DB_ERR_INVALID_SQL);

    assert(slime_cap_db_dbconn_close(conn) == (uint32_t)SLIME_DB_OK);

    printf("ALL runtime/slime-rt-store slime_cap_db tests passed.\n");
    return 0;
}
