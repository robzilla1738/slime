// Diagnostic host only. Use the Node process's SQLite API and allocator.
// Linking a second SQLite copy would report the wrong process-global totals.
#include <sqlite3ext.h>
#include <stdio.h>
#ifdef SQLITE_OMIT_LOAD_EXTENSION
#error Set SQLITE_INCLUDE to a directory with extension-capable SQLite headers.
#endif
#ifdef __APPLE__
#include <malloc/malloc.h>
#else
#include <malloc.h>
#endif
SQLITE_EXTENSION_INIT1

static void sample(sqlite3_context *ctx, int argc, sqlite3_value **argv) {
    (void)argc;
    (void)argv;
    sqlite3 *db = sqlite3_context_db_handle(ctx);
    int cache, schema, statements, unused;
    if (sqlite3_db_status(db, SQLITE_DBSTATUS_CACHE_USED, &cache, &unused, 0) != SQLITE_OK ||
        sqlite3_db_status(db, SQLITE_DBSTATUS_SCHEMA_USED, &schema, &unused, 0) != SQLITE_OK ||
        sqlite3_db_status(db, SQLITE_DBSTATUS_STMT_USED, &statements, &unused, 0) != SQLITE_OK) {
        sqlite3_result_error(ctx, "SQLite connection statistics unavailable", -1);
        return;
    }
    char data[512];
#ifdef __APPLE__
    malloc_statistics_t stats;
    malloc_zone_statistics(malloc_default_zone(), &stats);
    const char *allocator = "macos_default_zone";
    const size_t used = stats.size_in_use;
    const size_t reserved = stats.size_allocated;
    const size_t mapped = 0;
#elif defined(__GLIBC__) && __GLIBC_PREREQ(2, 33)
    const struct mallinfo2 stats = mallinfo2();
    const char *allocator = "glibc";
    const size_t used = stats.uordblks;
    const size_t reserved = stats.arena;
    const size_t mapped = stats.hblkhd;
#else
#error The diagnostic requires glibc 2.33+ or macOS.
#endif
    int n = snprintf(data, sizeof data,
        "{\"sqliteBytes\":%lld,\"cacheBytes\":%d,\"schemaBytes\":%d,\"statementBytes\":%d,"
        "\"allocator\":\"%s\",\"inUseBytes\":%zu,\"reservedBytes\":%zu,\"mmapBytes\":%zu}",
        (long long)sqlite3_memory_used(), cache, schema, statements, allocator, used, reserved, mapped);
    if (n < 0 || (size_t)n >= sizeof data) {
        sqlite3_result_error(ctx, "invalid memory sample", -1);
        return;
    }
    sqlite3_result_text(ctx, data, n, SQLITE_TRANSIENT);
}

int sqlite3_extension_init(sqlite3 *db, char **error, const sqlite3_api_routines *api) {
    (void)error;
    SQLITE_EXTENSION_INIT2(api);
    return sqlite3_create_function(db, "memory_sample", 0, SQLITE_UTF8 | SQLITE_DIRECTONLY,
                                   NULL, sample, NULL, NULL);
}
