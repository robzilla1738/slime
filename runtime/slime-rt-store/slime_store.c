#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_store.h"

#include <errno.h>
#include <limits.h>
#include <math.h>
#include <pthread.h>
/* SQLite distributions can omit the hook. Keep the full snapshot path
 * linkable even on Linux with a minimal SQLite library. */
#if defined(SLIME_STORE_RECORDING) && defined(__linux__) && defined(__GNUC__)
#define SLIME_PREUPDATE 1
#ifndef SQLITE_ENABLE_PREUPDATE_HOOK
#define SQLITE_ENABLE_PREUPDATE_HOOK 1
#endif
#endif
#include <sqlite3.h>
#ifdef SLIME_PREUPDATE
#pragma weak sqlite3_preupdate_hook
#pragma weak sqlite3_preupdate_old
#pragma weak sqlite3_preupdate_new
#pragma weak sqlite3_preupdate_count
#endif
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#ifdef SLIME_STORE_FAULT_INJECT
/* Deterministic test hooks. They compile out of production builds. */
static _Atomic uint32_t g_test_alloc_serial = 0u;
static _Atomic uint32_t g_test_alloc_fail_at = 0u;
static _Atomic uint32_t g_test_sqlite_serial = 0u;
static _Atomic uint32_t g_test_sqlite_fail_at = 0u;
static _Atomic bool g_test_handle_alloc_fail = false;

static bool test_fault_serial(_Atomic uint32_t *serial, _Atomic uint32_t *fail_at) {
    uint32_t fail = atomic_load(fail_at);
    uint32_t n = atomic_fetch_add(serial, 1u) + 1u;
    return fail != 0u && n == fail;
}
#endif

/* Allocation helpers avoid redefining standard allocation macro names, so a
 * translation unit that includes this file can interpose them itself (for
 * example snapshot_capacity.c defines realloc before including slime_store.c).
 * The calls below still expand through any interposition macro from the
 * including translation unit. */
static void *slime_store_malloc(size_t size) {
#ifdef SLIME_STORE_FAULT_INJECT
    if (test_fault_serial(&g_test_alloc_serial, &g_test_alloc_fail_at)) return NULL;
#endif
    return malloc(size);
}

static void *slime_store_calloc(size_t count, size_t size) {
#ifdef SLIME_STORE_FAULT_INJECT
    if (test_fault_serial(&g_test_alloc_serial, &g_test_alloc_fail_at)) return NULL;
#endif
    return calloc(count, size);
}

static void *slime_store_realloc(void *ptr, size_t size) {
#ifdef SLIME_STORE_FAULT_INJECT
    if (test_fault_serial(&g_test_alloc_serial, &g_test_alloc_fail_at)) return NULL;
#endif
    return realloc(ptr, size);
}

/* ============================================================================
 * Shared CRC32C and SLMF WAL framing (v0.0.6 compatible)
 * ============================================================================ */

static const uint32_t crc32c_table[256] = {
    0x00000000u, 0xf26b8303u, 0xe13b70f7u, 0x1350f3f4u, 0xc79a971fu, 0x35f1141cu, 0x26a1e7e8u, 0xd4ca64ebu,
    0x8ad958cfu, 0x78b2dbccu, 0x6be22838u, 0x9989ab3bu, 0x4d43cfd0u, 0xbf284cd3u, 0xac78bf27u, 0x5e133c24u,
    0x105ec76fu, 0xe235446cu, 0xf165b798u, 0x030e349bu, 0xd7c45070u, 0x25afd373u, 0x36ff2087u, 0xc494a384u,
    0x9a879fa0u, 0x68ec1ca3u, 0x7bbcef57u, 0x89d76c54u, 0x5d1d08bfu, 0xaf768bbcu, 0xbc267848u, 0x4e4dfb4bu,
    0x20bd8edeu, 0xd2d60dddu, 0xc186fe29u, 0x33ed7d2au, 0xe72719c1u, 0x154c9ac2u, 0x061c6936u, 0xf477ea35u,
    0xaa64d611u, 0x580f5512u, 0x4b5fa6e6u, 0xb93425e5u, 0x6dfe410eu, 0x9f95c20du, 0x8cc531f9u, 0x7eaeb2fau,
    0x30e349b1u, 0xc288cab2u, 0xd1d83946u, 0x23b3ba45u, 0xf779deaeu, 0x05125dadu, 0x1642ae59u, 0xe4292d5au,
    0xba3a117eu, 0x4851927du, 0x5b016189u, 0xa96ae28au, 0x7da08661u, 0x8fcb0562u, 0x9c9bf696u, 0x6ef07595u,
    0x417b1dbcu, 0xb3109ebfu, 0xa0406d4bu, 0x522bee48u, 0x86e18aa3u, 0x748a09a0u, 0x67dafa54u, 0x95b17957u,
    0xcba24573u, 0x39c9c670u, 0x2a993584u, 0xd8f2b687u, 0x0c38d26cu, 0xfe53516fu, 0xed03a29bu, 0x1f682198u,
    0x5125dad3u, 0xa34e59d0u, 0xb01eaa24u, 0x42752927u, 0x96bf4dccu, 0x64d4cecfu, 0x77843d3bu, 0x85efbe38u,
    0xdbfc821cu, 0x2997011fu, 0x3ac7f2ebu, 0xc8ac71e8u, 0x1c661503u, 0xee0d9600u, 0xfd5d65f4u, 0x0f36e6f7u,
    0x61c69362u, 0x93ad1061u, 0x80fde395u, 0x72966096u, 0xa65c047du, 0x5437877eu, 0x4767748au, 0xb50cf789u,
    0xeb1fcbadu, 0x197448aeu, 0x0a24bb5au, 0xf84f3859u, 0x2c855cb2u, 0xdeeedfb1u, 0xcdbe2c45u, 0x3fd5af46u,
    0x7198540du, 0x83f3d70eu, 0x90a324fau, 0x62c8a7f9u, 0xb602c312u, 0x44694011u, 0x5739b3e5u, 0xa55230e6u,
    0xfb410cc2u, 0x092a8fc1u, 0x1a7a7c35u, 0xe811ff36u, 0x3cdb9bddu, 0xceb018deu, 0xdde0eb2au, 0x2f8b6829u,
    0x82f63b78u, 0x709db87bu, 0x63cd4b8fu, 0x91a6c88cu, 0x456cac67u, 0xb7072f64u, 0xa457dc90u, 0x563c5f93u,
    0x082f63b7u, 0xfa44e0b4u, 0xe9141340u, 0x1b7f9043u, 0xcfb5f4a8u, 0x3dde77abu, 0x2e8e845fu, 0xdce5075cu,
    0x92a8fc17u, 0x60c37f14u, 0x73938ce0u, 0x81f80fe3u, 0x55326b08u, 0xa759e80bu, 0xb4091bffu, 0x466298fcu,
    0x1871a4d8u, 0xea1a27dbu, 0xf94ad42fu, 0x0b21572cu, 0xdfeb33c7u, 0x2d80b0c4u, 0x3ed04330u, 0xccbbc033u,
    0xa24bb5a6u, 0x502036a5u, 0x4370c551u, 0xb11b4652u, 0x65d122b9u, 0x97baa1bau, 0x84ea524eu, 0x7681d14du,
    0x2892ed69u, 0xdaf96e6au, 0xc9a99d9eu, 0x3bc21e9du, 0xef087a76u, 0x1d63f975u, 0x0e330a81u, 0xfc588982u,
    0xb21572c9u, 0x407ef1cau, 0x532e023eu, 0xa145813du, 0x758fe5d6u, 0x87e466d5u, 0x94b49521u, 0x66df1622u,
    0x38cc2a06u, 0xcaa7a905u, 0xd9f75af1u, 0x2b9cd9f2u, 0xff56bd19u, 0x0d3d3e1au, 0x1e6dcdeeu, 0xec064eedu,
    0xc38d26c4u, 0x31e6a5c7u, 0x22b65633u, 0xd0ddd530u, 0x0417b1dbu, 0xf67c32d8u, 0xe52cc12cu, 0x1747422fu,
    0x49547e0bu, 0xbb3ffd08u, 0xa86f0efcu, 0x5a048dffu, 0x8ecee914u, 0x7ca56a17u, 0x6ff599e3u, 0x9d9e1ae0u,
    0xd3d3e1abu, 0x21b862a8u, 0x32e8915cu, 0xc083125fu, 0x144976b4u, 0xe622f5b7u, 0xf5720643u, 0x07198540u,
    0x590ab964u, 0xab613a67u, 0xb831c993u, 0x4a5a4a90u, 0x9e902e7bu, 0x6cfbad78u, 0x7fab5e8cu, 0x8dc0dd8fu,
    0xe330a81au, 0x115b2b19u, 0x020bd8edu, 0xf0605beeu, 0x24aa3f05u, 0xd6c1bc06u, 0xc5914ff2u, 0x37faccf1u,
    0x69e9f0d5u, 0x9b8273d6u, 0x88d28022u, 0x7ab90321u, 0xae7367cau, 0x5c18e4c9u, 0x4f48173du, 0xbd23943eu,
    0xf36e6f75u, 0x0105ec76u, 0x12551f82u, 0xe03e9c81u, 0x34f4f86au, 0xc69f7b69u, 0xd5cf889du, 0x27a40b9eu,
    0x79b737bau, 0x8bdcb4b9u, 0x988c474du, 0x6ae7c44eu, 0xbe2da0a5u, 0x4c4623a6u, 0x5f16d052u, 0xad7d5351u,
};

uint32_t slime_crc32c(const uint8_t *data, size_t len) {
    uint32_t crc = 0xffffffffu;
    for (size_t i = 0; i < len; ++i) {
        crc = crc32c_table[(crc ^ data[i]) & 0xffu] ^ (crc >> 8);
    }
    return ~crc;
}

static void write_u16_le(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
}

static void write_u32_le(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
    p[2] = (uint8_t)((v >> 16) & 0xffu);
    p[3] = (uint8_t)((v >> 24) & 0xffu);
}

static void write_u64_le(uint8_t *p, uint64_t v) {
    for (int i = 0; i < 8; ++i) {
        p[i] = (uint8_t)((v >> (i * 8)) & 0xffu);
    }
}

static uint32_t read_u32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint64_t read_u64_le(const uint8_t *p) {
    uint64_t v = 0;
    for (int i = 0; i < 8; ++i) {
        v |= ((uint64_t)p[i]) << (i * 8);
    }
    return v;
}

size_t slime_wal_frame_encode(
    uint64_t seq,
    const char *table,
    const uint8_t *key,
    size_t key_len,
    const uint8_t *val,
    size_t val_len,
    bool is_delete,
    uint8_t *out,
    size_t out_cap
) {
    if (!table || (!key && key_len > 0) || (!is_delete && !val && val_len > 0) || !out) {
        return 0;
    }
    size_t tlen = strlen(table);
    if (tlen > 0xffffu || key_len > 0xffffffffu || val_len > 0xffffffffu) {
        return 0;
    }
    uint64_t payload_len64 =
        1ULL + 2ULL + (uint64_t)tlen + 4ULL + (uint64_t)key_len + (is_delete ? 0ULL : (4ULL + (uint64_t)val_len));
    if (payload_len64 > 0xffffffffULL || payload_len64 + 24ULL > (uint64_t)out_cap) {
        return 0;
    }
    uint32_t payload_len = (uint32_t)payload_len64;
    size_t total = 20u + (size_t)payload_len + 4u;
    memcpy(out, "SLMF", 4);
    write_u64_le(out + 4, seq);
    write_u32_le(out + 12, 1u);
    write_u32_le(out + 16, payload_len);
    size_t pos = 20u;
    out[pos++] = is_delete ? 0x02u : 0x01u;
    write_u16_le(out + pos, (uint16_t)tlen);
    pos += 2u;
    memcpy(out + pos, table, tlen);
    pos += tlen;
    write_u32_le(out + pos, (uint32_t)key_len);
    pos += 4u;
    if (key_len > 0) {
        memcpy(out + pos, key, key_len);
        pos += key_len;
    }
    if (!is_delete) {
        write_u32_le(out + pos, (uint32_t)val_len);
        pos += 4u;
        if (val_len > 0) {
            memcpy(out + pos, val, val_len);
            pos += val_len;
        }
    }
    write_u32_le(out + pos, slime_crc32c(out, pos));
    return total;
}

bool slime_wal_frame_verify(const uint8_t *buf, size_t len, uint64_t *out_seq, size_t *out_consumed) {
    if (!buf || len < 24u || memcmp(buf, "SLMF", 4) != 0) {
        return false;
    }
    uint64_t seq = read_u64_le(buf + 4);
    uint32_t op_count = read_u32_le(buf + 12);
    uint32_t payload_len = read_u32_le(buf + 16);
    if ((size_t)payload_len > len - 24u) {
        return false;
    }
    size_t body_end = 20u + (size_t)payload_len;
    uint32_t expected_crc = read_u32_le(buf + body_end);
    if (slime_crc32c(buf, body_end) != expected_crc) {
        return false;
    }
    size_t pos = 20u;
    for (uint32_t i = 0; i < op_count; ++i) {
        if (pos >= body_end) return false;
        uint8_t tag = buf[pos++];
        if (body_end - pos < 2u) return false;
        size_t tlen = (size_t)buf[pos] | ((size_t)buf[pos + 1] << 8);
        pos += 2u;
        if (body_end - pos < tlen) return false;
        pos += tlen;
        if (body_end - pos < 4u) return false;
        size_t klen = (size_t)read_u32_le(buf + pos);
        pos += 4u;
        if (body_end - pos < klen) return false;
        pos += klen;
        if (tag == 0x01u) {
            if (body_end - pos < 4u) return false;
            size_t vlen = (size_t)read_u32_le(buf + pos);
            pos += 4u;
            if (body_end - pos < vlen) return false;
            pos += vlen;
        } else if (tag != 0x02u) {
            return false;
        }
    }
    if (pos != body_end) {
        return false;
    }
    if (out_seq) *out_seq = seq;
    if (out_consumed) *out_consumed = body_end + 4u;
    return true;
}

/* ============================================================================
 * Legacy pointer-based SQLite3 wrapper (v0.0.6 compatible)
 * ============================================================================ */

struct slime_sqlite_db {
    sqlite3 *raw;
    uint32_t active_stmts;
};

struct slime_sqlite_stmt {
    slime_sqlite_db_t *db;
    sqlite3_stmt *raw;
    bool finalized;
};

int slime_sqlite_open(const char *path, slime_sqlite_db_t **out_db) {
    if (!path || !out_db) return SLIME_SQL_ERR_INVALID;
    slime_sqlite_db_t *db = (slime_sqlite_db_t *)slime_store_calloc(1, sizeof(*db));
    if (!db) return SLIME_SQL_ERR;
    if (sqlite3_open(path, &db->raw) != SQLITE_OK) {
        if (db->raw) sqlite3_close(db->raw);
        free(db);
        return SLIME_SQL_ERR;
    }
    *out_db = db;
    return SLIME_SQL_OK;
}

uint32_t slime_sqlite_active_stmts(const slime_sqlite_db_t *db) {
    return db ? db->active_stmts : 0u;
}

int slime_sqlite_close(slime_sqlite_db_t *db) {
    if (!db) return SLIME_SQL_ERR_INVALID;
    if (db->active_stmts > 0u) return SLIME_SQL_ERR_ACTIVE;
    int rc = sqlite3_close(db->raw);
    if (rc != SQLITE_OK) return SLIME_SQL_ERR;
    free(db);
    return SLIME_SQL_OK;
}

int slime_sqlite_exec(slime_sqlite_db_t *db, const char *sql) {
    if (!db || !db->raw || !sql) return SLIME_SQL_ERR_INVALID;
    char *errmsg = NULL;
    int rc = sqlite3_exec(db->raw, sql, NULL, NULL, &errmsg);
    if (errmsg) sqlite3_free(errmsg);
    return rc == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_prepare(slime_sqlite_db_t *db, const char *sql, slime_sqlite_stmt_t **out_stmt) {
    if (!db || !db->raw || !sql || !out_stmt) return SLIME_SQL_ERR_INVALID;
    slime_sqlite_stmt_t *stmt = (slime_sqlite_stmt_t *)slime_store_calloc(1, sizeof(*stmt));
    if (!stmt) return SLIME_SQL_ERR;
    if (sqlite3_prepare_v2(db->raw, sql, -1, &stmt->raw, NULL) != SQLITE_OK) {
        free(stmt);
        return SLIME_SQL_ERR;
    }
    stmt->db = db;
    stmt->finalized = false;
    db->active_stmts += 1u;
    *out_stmt = stmt;
    return SLIME_SQL_OK;
}

static bool legacy_stmt_live(const slime_sqlite_stmt_t *stmt) {
    return stmt && !stmt->finalized && stmt->raw;
}

int slime_sqlite_bind_i64(slime_sqlite_stmt_t *stmt, int idx, int64_t val) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    return sqlite3_bind_int64(stmt->raw, idx, (sqlite3_int64)val) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_f64(slime_sqlite_stmt_t *stmt, int idx, double val) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    return sqlite3_bind_double(stmt->raw, idx, val) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_text(slime_sqlite_stmt_t *stmt, int idx, const char *text, size_t len) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    if ((!text && len > 0) || len > (size_t)INT_MAX) return SLIME_SQL_ERR_INVALID;
    return sqlite3_bind_text(stmt->raw, idx, text ? text : "", (int)len, SQLITE_TRANSIENT) == SQLITE_OK
        ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_blob(slime_sqlite_stmt_t *stmt, int idx, const uint8_t *data, size_t len) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    if ((!data && len > 0) || len > (size_t)INT_MAX) return SLIME_SQL_ERR_INVALID;
    return sqlite3_bind_blob(stmt->raw, idx, data ? data : (const uint8_t *)"", (int)len, SQLITE_TRANSIENT) == SQLITE_OK
        ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_null(slime_sqlite_stmt_t *stmt, int idx) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    return sqlite3_bind_null(stmt->raw, idx) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_step(slime_sqlite_stmt_t *stmt) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    int rc = sqlite3_step(stmt->raw);
    if (rc == SQLITE_ROW) return SLIME_SQL_ROW;
    if (rc == SQLITE_DONE) return SLIME_SQL_DONE;
    return SLIME_SQL_ERR;
}

int slime_sqlite_reset(slime_sqlite_stmt_t *stmt) {
    if (!legacy_stmt_live(stmt)) return SLIME_SQL_ERR_FINALIZED;
    return sqlite3_reset(stmt->raw) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

bool slime_sqlite_col_is_null(const slime_sqlite_stmt_t *stmt, int col) {
    if (!legacy_stmt_live(stmt)) return true;
    return sqlite3_column_type(stmt->raw, col) == SQLITE_NULL;
}

int64_t slime_sqlite_col_i64(const slime_sqlite_stmt_t *stmt, int col) {
    if (!legacy_stmt_live(stmt)) return 0;
    return (int64_t)sqlite3_column_int64(stmt->raw, col);
}

double slime_sqlite_col_f64(const slime_sqlite_stmt_t *stmt, int col) {
    if (!legacy_stmt_live(stmt)) return 0.0;
    return sqlite3_column_double(stmt->raw, col);
}

const char *slime_sqlite_col_text(const slime_sqlite_stmt_t *stmt, int col, size_t *out_len) {
    if (!legacy_stmt_live(stmt)) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    const unsigned char *p = sqlite3_column_text(stmt->raw, col);
    if (out_len) *out_len = (size_t)sqlite3_column_bytes(stmt->raw, col);
    return (const char *)p;
}

const uint8_t *slime_sqlite_col_blob(const slime_sqlite_stmt_t *stmt, int col, size_t *out_len) {
    if (!legacy_stmt_live(stmt)) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    const uint8_t *p = (const uint8_t *)sqlite3_column_blob(stmt->raw, col);
    if (out_len) *out_len = (size_t)sqlite3_column_bytes(stmt->raw, col);
    return p;
}

int slime_sqlite_finalize(slime_sqlite_stmt_t *stmt) {
    if (!stmt) return SLIME_SQL_ERR_INVALID;
    if (stmt->finalized) return SLIME_SQL_ERR_FINALIZED;
    int rc = sqlite3_finalize(stmt->raw);
    stmt->raw = NULL;
    stmt->finalized = true;
    if (stmt->db && stmt->db->active_stmts > 0u) stmt->db->active_stmts -= 1u;
    free(stmt);
    return rc == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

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

/* ============================================================================
 * Error mapping, UTF-8 validation, deadlines, and recorder/fault helpers
 * ============================================================================ */

static void set_conn_err(v1_conn_t *conn, int db_err, int sqlite_ext_err, const char *msg) {
    if (!conn) return;
    conn->last_db_err = db_err;
    conn->last_sqlite_ext_err = sqlite_ext_err;
    if (msg && msg[0] != '\0') {
        size_t n = strlen(msg);
        if (n >= SLIME_LAST_ERR_CAP) n = SLIME_LAST_ERR_CAP - 1u;
        memcpy(conn->last_err_msg, msg, n);
        conn->last_err_msg[n] = '\0';
    } else {
        conn->last_err_msg[0] = '\0';
    }
}

static void clear_conn_err(v1_conn_t *conn) {
    if (!conn) return;
    conn->last_db_err = SLIME_DB_OK;
    conn->last_sqlite_ext_err = SQLITE_OK;
    conn->last_err_msg[0] = '\0';
}

static int map_sqlite_err(int ext_rc, bool hit_deadline, bool cancelled) {
    if (cancelled || ext_rc == SQLITE_INTERRUPT) {
        return SLIME_DB_ERR_CANCELLED;
    }
    int base = ext_rc & 0xff;
    switch (base) {
        case SQLITE_OK:
        case SQLITE_ROW:
        case SQLITE_DONE:
            return SLIME_DB_OK;
        case SQLITE_BUSY:
            return hit_deadline ? SLIME_DB_ERR_TIMED_OUT : SLIME_DB_ERR_BUSY;
        case SQLITE_LOCKED:
            return hit_deadline ? SLIME_DB_ERR_TIMED_OUT : SLIME_DB_ERR_LOCKED;
        case SQLITE_FULL:
            return SLIME_DB_ERR_NO_SPACE;
        case SQLITE_IOERR:
        case SQLITE_CORRUPT:
        case SQLITE_NOTADB:
            return SLIME_DB_ERR_IO;
        case SQLITE_CONSTRAINT:
            if (ext_rc == SQLITE_CONSTRAINT_UNIQUE || ext_rc == SQLITE_CONSTRAINT_PRIMARYKEY) {
                return SLIME_DB_ERR_UNIQUE_CONFLICT;
            }
            if (ext_rc == SQLITE_CONSTRAINT_NOTNULL) {
                return SLIME_DB_ERR_NULL_VIOLATION;
            }
            return SLIME_DB_ERR_CONSTRAINT;
        case SQLITE_RANGE:
        case SQLITE_MISMATCH:
            return SLIME_DB_ERR_RANGE;
        case SQLITE_SCHEMA:
            return SLIME_DB_ERR_SCHEMA_MISMATCH;
        case SQLITE_PERM:
        case SQLITE_READONLY:
        case SQLITE_AUTH:
        case SQLITE_CANTOPEN:
            return SLIME_DB_ERR_PERMISSION_DENIED;
        case SQLITE_ERROR:
            return SLIME_DB_ERR_INVALID_SQL;
        default:
            return SLIME_DB_ERR_OTHER;
    }
}

static int record_sqlite_err(v1_conn_t *conn, int fallback_rc) {
    int ext_rc = conn->raw ? sqlite3_extended_errcode(conn->raw) : fallback_rc;
    if (ext_rc == SQLITE_OK) ext_rc = fallback_rc;
    bool cancelled = atomic_load(&conn->cancelled);
    int mapped = map_sqlite_err(ext_rc, conn->op_hit_deadline, cancelled);
    const char *msg = conn->raw ? sqlite3_errmsg(conn->raw) : "sqlite error";
    set_conn_err(conn, mapped, ext_rc, msg);
    return mapped;
}

static uint64_t effective_deadline_ns(const v1_conn_t *conn, uint64_t op_deadline_ns) {
    uint64_t d = op_deadline_ns != 0ULL ? op_deadline_ns : conn->conn_deadline_ns;
    if (d == 0ULL) {
        return 0ULL;
    }
    return d;
}

static void arm_op_deadline(v1_conn_t *conn, uint64_t op_deadline_ns) {
    conn->op_deadline_ns = effective_deadline_ns(conn, op_deadline_ns);
    conn->op_hit_deadline = false;
    uint64_t now = slime_store_v1_monotonic_now_ns();
    if (conn->busy_timeout_ms > 0u) {
        uint64_t delta = (uint64_t)conn->busy_timeout_ms * 1000000ULL;
        conn->op_timeout_end_ns = (UINT64_MAX - now < delta) ? UINT64_MAX : now + delta;
    } else {
        conn->op_timeout_end_ns = now;
    }
}

static int check_cancel_or_deadline(v1_conn_t *conn) {
    if (atomic_load(&conn->cancelled)) {
        set_conn_err(conn, SLIME_DB_ERR_CANCELLED, SQLITE_INTERRUPT, "operation cancelled");
        return SLIME_DB_ERR_CANCELLED;
    }
    if (conn->op_deadline_ns != 0ULL && slime_store_v1_monotonic_now_ns() >= conn->op_deadline_ns) {
        conn->op_hit_deadline = true;
        set_conn_err(conn, SLIME_DB_ERR_TIMED_OUT, SQLITE_BUSY, "monotonic deadline exceeded");
        return SLIME_DB_ERR_TIMED_OUT;
    }
    return SLIME_DB_OK;
}

static int slime_busy_cb(void *ctx, int count) {
    v1_conn_t *conn = (v1_conn_t *)ctx;
    if (!conn || atomic_load(&conn->cancelled)) {
        return 0;
    }
    uint64_t now = slime_store_v1_monotonic_now_ns();
    uint64_t limit = conn->op_timeout_end_ns;
    if (conn->op_deadline_ns != 0ULL && conn->op_deadline_ns < limit) {
        limit = conn->op_deadline_ns;
    }
    if (now >= limit) {
        conn->op_hit_deadline = true;
        return 0;
    }
    uint64_t remaining = limit - now;
    uint64_t backoff_ns = count < 4 ? 500000ULL : (count < 16 ? 2000000ULL : 8000000ULL);
    if (backoff_ns > remaining) backoff_ns = remaining;
    sleep_ns(backoff_ns);
    return 1;
}

static int slime_progress_cb(void *ctx) {
    v1_conn_t *conn = (v1_conn_t *)ctx;
    if (!conn) return 0;
    if (atomic_load(&conn->cancelled)) return 1;
    if (conn->op_deadline_ns != 0ULL && slime_store_v1_monotonic_now_ns() >= conn->op_deadline_ns) {
        conn->op_hit_deadline = true;
        return 1;
    }
    return 0;
}

static bool valid_utf8(const uint8_t *s, size_t len) {
    size_t i = 0u;
    while (i < len) {
        uint8_t b0 = s[i];
        if (b0 < 0x80u) {
            i += 1u;
        } else if ((b0 & 0xe0u) == 0xc0u) {
            if (i + 1u >= len || b0 < 0xc2u || (s[i + 1u] & 0xc0u) != 0x80u) return false;
            i += 2u;
        } else if ((b0 & 0xf0u) == 0xe0u) {
            if (i + 2u >= len) return false;
            uint8_t b1 = s[i + 1u], b2 = s[i + 2u];
            if ((b1 & 0xc0u) != 0x80u || (b2 & 0xc0u) != 0x80u) return false;
            if (b0 == 0xe0u && b1 < 0xa0u) return false;
            if (b0 == 0xedu && b1 >= 0xa0u) return false; /* surrogate */
            i += 3u;
        } else if ((b0 & 0xf8u) == 0xf0u) {
            if (i + 3u >= len) return false;
            uint8_t b1 = s[i + 1u], b2 = s[i + 2u], b3 = s[i + 3u];
            if ((b1 & 0xc0u) != 0x80u || (b2 & 0xc0u) != 0x80u || (b3 & 0xc0u) != 0x80u) return false;
            if (b0 == 0xf0u && b1 < 0x90u) return false;
            if (b0 == 0xf4u && b1 >= 0x90u) return false;
            if (b0 > 0xf4u) return false;
            i += 4u;
        } else {
            return false;
        }
    }
    return true;
}

static bool ascii_eq_ci(const char *a, const char *b) {
    if (!a || !b) return false;
    while (*a && *b) {
        unsigned char ca = (unsigned char)*a++;
        unsigned char cb = (unsigned char)*b++;
        if (ca >= 'A' && ca <= 'Z') ca = (unsigned char)(ca + ('a' - 'A'));
        if (cb >= 'A' && cb <= 'Z') cb = (unsigned char)(cb + ('a' - 'A'));
        if (ca != cb) return false;
    }
    return *a == '\0' && *b == '\0';
}

static bool sql_tail_is_empty(const char *tail) {
    if (!tail) return true;
    const unsigned char *p = (const unsigned char *)tail;
    while (*p) {
        if (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n' || *p == ';') {
            p++;
        } else if (p[0] == '-' && p[1] == '-') {
            p += 2;
            while (*p && *p != '\n') p++;
        } else if (p[0] == '/' && p[1] == '*') {
            p += 2;
            while (*p && !(p[0] == '*' && p[1] == '/')) p++;
            if (*p) p += 2;
        } else {
            return false;
        }
    }
    return true;
}

#ifdef SLIME_STORE_RECORDING
static void release_scan(record_scan_t *scan) {
    sqlite3_finalize(scan->stmt);
    sqlite3_free(scan->table);
    free(scan->ddl);
    free(scan->changes.data);
    free(scan->ref_tpl.data);
    free(scan->cols_tpl.data);
    *scan = (record_scan_t){0};
}

static void clear_record_scans(record_queries_t *q) {
    for (size_t i = 0; i < RECORD_SCAN_SLOTS; ++i) release_scan(&q->scans[i]);
    q->next = 0;
    q->user_observed = false;
}

static void release_record_queries(v1_conn_t *conn) {
    record_queries_t *q = &conn->queries;
    free(q->scratch.data);
    sqlite3_finalize(q->schema);
    sqlite3_finalize(q->user);
    sqlite3_finalize(q->ddl);
    sqlite3_finalize(q->data);
    clear_record_scans(q);
    memset(q, 0, sizeof(*q));
}
#else
#define release_record_queries(c) ((void)0)
#endif

static int query_u64_pragma(v1_conn_t *conn, const char *sql, uint64_t *out_val) {
    sqlite3_stmt *temporary = NULL;
    sqlite3_stmt **slot = &temporary;
#ifdef SLIME_STORE_RECORDING
    if (conn->recorder_cb) {
        if (strcmp(sql, "PRAGMA data_version;") == 0) slot = &conn->queries.data;
        if (strcmp(sql, "PRAGMA schema_version;") == 0) slot = &conn->queries.schema;
        if (strcmp(sql, "PRAGMA user_version;") == 0) slot = &conn->queries.user;
    }
#endif
    if (!*slot) {
        int rc = sqlite3_prepare_v2(conn->raw, sql, -1, slot, NULL);
        if (rc != SQLITE_OK) return record_sqlite_err(conn, rc);
    }
    int rc = sqlite3_step(*slot);
    if (rc != SQLITE_ROW) {
        int mapped = rc == SQLITE_DONE ? SLIME_DB_ERR_IO : record_sqlite_err(conn, rc);
        sqlite3_finalize(*slot);
        *slot = NULL;
        return mapped;
    }
    int64_t v = sqlite3_column_int64(*slot, 0);
    int frc = temporary ? sqlite3_finalize(temporary) : sqlite3_reset(*slot);
    if (frc != SQLITE_OK) return record_sqlite_err(conn, frc);
    *out_val = (uint64_t)v;
    return SLIME_DB_OK;
}

static int check_schema_expectation(v1_conn_t *conn) {
    if (!conn->expect_schema_ver) return SLIME_DB_OK;
    uint64_t ver = 0ULL;
    int rc = query_u64_pragma(conn, "PRAGMA user_version;", &ver);
    if (rc != SLIME_DB_OK) return rc;
    if (ver != conn->expected_schema_ver) {
        char msg[96];
        snprintf(msg, sizeof(msg), "schema version mismatch: expected %llu, got %llu",
                 (unsigned long long)conn->expected_schema_ver, (unsigned long long)ver);
        set_conn_err(conn, SLIME_DB_ERR_SCHEMA_MISMATCH, SQLITE_SCHEMA, msg);
        return SLIME_DB_ERR_SCHEMA_MISMATCH;
    }
    return SLIME_DB_OK;
}

static bool buf_reserve(byte_buf_t *b, size_t extra) {
#ifdef SLIME_STORE_RECORDING
    if (b->limit && extra > b->limit - b->len) {
        b->truncated = true;
        return false;
    }
#endif
    if (extra > SIZE_MAX - b->len) return false;
    size_t need = b->len + extra;
    if (need <= b->cap) return true;
    size_t next = b->cap == 0u ? 128u : b->cap * 2u;
    while (next < need) {
        if (next > SIZE_MAX / 2u) {
            next = need;
            break;
        }
        next *= 2u;
    }
#ifdef SLIME_STORE_RECORDING
    if (b->limit && next > b->limit) next = b->limit;
#endif
    uint8_t *p = (uint8_t *)slime_store_realloc(b->data, next);
    if (!p) return false;
    b->data = p;
    b->cap = next;
    return true;
}

static bool buf_push(byte_buf_t *b, const void *src, size_t n) {
    if (!buf_reserve(b, n)) return false;
    if (n > 0u) memcpy(b->data + b->len, src, n);
    b->len += n;
    return true;
}

static bool buf_push_u8(byte_buf_t *b, uint8_t v) { return buf_push(b, &v, 1u); }

#ifdef SLIME_STORE_RECORDING
static bool buf_push_u16_le(byte_buf_t *b, uint16_t v) {
    uint8_t t[2];
    write_u16_le(t, v);
    return buf_push(b, t, 2u);
}
static bool buf_push_u32_le(byte_buf_t *b, uint32_t v) {
    uint8_t t[4];
    write_u32_le(t, v);
    return buf_push(b, t, 4u);
}
static bool buf_push_u64_le(byte_buf_t *b, uint64_t v) {
    uint8_t t[8];
    write_u64_le(t, v);
    return buf_push(b, t, 8u);
}

static void str_list_free(str_list_t *list) {
    for (size_t i = 0u; i < list->count; ++i) free(list->items[i]);
    free(list->items);
    list->items = NULL;
    list->count = 0u;
    list->cap = 0u;
}
static bool str_list_contains(const str_list_t *list, const char *s) {
    for (size_t i = 0u; i < list->count; ++i) {
        if (strcmp(list->items[i], s) == 0 || ascii_eq_ci(list->items[i], s)) return true;
    }
    return false;
}

static bool str_list_add_unique(str_list_t *list, const char *s) {
    if (!s || s[0] == '\0') return false;
    if (str_list_contains(list, s)) return true;
    if (list->count == list->cap) {
        size_t next = list->cap == 0u ? 4u : list->cap * 2u;
        char **grown = (char **)slime_store_realloc(list->items, next * sizeof(char *));
        if (!grown) return false;
        list->items = grown;
        list->cap = next;
    }
    size_t n = strlen(s);
    char *copy = (char *)slime_store_malloc(n + 1u);
    if (!copy) return false;
    memcpy(copy, s, n + 1u);
    list->items[list->count++] = copy;
    return true;
}

static void emit_event(
    v1_conn_t *conn,
    uint16_t event_kind,
    uint32_t op_code,
    slime_store_handle_t tx_h,
    slime_store_handle_t stmt_h,
    int32_t db_err,
    int32_t sqlite_ext_err,
    uint8_t outcome,
    bool incomplete,
    uint64_t schema_version,
    uint64_t user_version,
    uint64_t changes,
    const char *detail,
    const uint8_t *payload,
    size_t payload_len
) {
    if (!conn || !conn->recorder_cb) return;
    if (incomplete || outcome == SLIME_DB_OUTCOME_UNCERTAIN)
        conn->queries.stale = true;
    slime_store_record_event_t ev;
    memset(&ev, 0, sizeof(ev));
    ev.seq = ++conn->event_seq;
    ev.event_kind = event_kind;
    ev.cap_id = (uint16_t)SLIME_CAP_DB;
    ev.op_code = op_code;
    ev.conn = conn->self_h;
    ev.tx = tx_h;
    ev.stmt = stmt_h;
    ev.db_err = db_err;
    ev.sqlite_ext_err = sqlite_ext_err;
    ev.outcome = outcome;
    ev.incomplete = incomplete;
    ev.schema_version = schema_version;
    ev.user_version = user_version;
    ev.changes = changes;
    ev.detail = detail;
    ev.payload = payload;
    ev.payload_len = payload_len;
    conn->recorder_cb(conn->recorder_ctx, &ev);
}

/* Each terminal outcome consumes its handle, including cancellations,
 * injected faults and forced cleanup. Failed attempts that leave a handle
 * open (for example, an active statement) never reach this function. */
static void emit_tx_end(v1_conn_t *conn, v1_tx_t *tx, uint32_t op, int err, int ext,
                        uint8_t outcome, uint64_t changes, const char *detail) {
    emit_event(conn, SLIME_STORE_EV_TX_OUTCOME, op, tx->self_h, 0, err, ext, outcome,
               outcome == SLIME_DB_OUTCOME_UNCERTAIN, tx->schema_version, 0, changes,
               detail, NULL, 0);
    emit_event(conn, SLIME_STORE_EV_HANDLE_CLOSE, op, tx->self_h, 0, err, ext, outcome,
               false, tx->schema_version, 0, 0, "tx", NULL, 0);
}

/* Bootstrap writes precede the first table baseline. After that, any
 * mutation outside a managed transaction can invalidate rewind, even
 * when there is no later BEGIN. Count actual changes, including triggers,
 * rather than reporting maintenance PRAGMAs or a no-op UPDATE as a gap. */
static sqlite3_int64 changes_before_statement(v1_conn_t *conn) {
    return !conn->active_tx && conn->record_full && conn->queries.has_history &&
           !conn->record_full() ? sqlite3_total_changes64(conn->raw) : -1;
}

static void check_unmanaged_write(v1_conn_t *conn, const v1_stmt_t *stmt,
                                  sqlite3_int64 before, int step_rc) {
    if (before < 0) return;
    bool ddl = stmt->destructive_ddl && step_rc == SQLITE_DONE;
    if (ddl || sqlite3_total_changes64(conn->raw) != before) {
        emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_EXEC, 0, stmt->self_h,
                   SLIME_DB_OK, SQLITE_OK, 0, true, 0, 0, 0,
                   ddl ? "schema_changed" : "untracked_table_write", NULL, 0);
        /* The gap invalidates cached scans. Do not report it a second time
         * as a different writer on the next BEGIN. */
        conn->queries.observed = false;
        conn->queries.has_history = false;
        clear_record_scans(&conn->queries);
    }
}

static int slime_authorizer_cb(
    void *ctx,
    int action,
    const char *arg1,
    const char *arg2,
    const char *db_name,
    const char *trigger
) {
    (void)arg2;
    (void)trigger;
    v1_conn_t *conn = (v1_conn_t *)ctx;
#ifdef SLIME_STORE_FAULT_INJECT
    if (conn && conn->deny_version_once && action == SQLITE_PRAGMA && !arg2 &&
        arg1 && ascii_eq_ci(arg1, conn->deny_version_once)) {
        conn->deny_version_once = NULL;
        return SQLITE_DENY;
    }
#endif
    if (!conn || conn->in_prestate || !conn->preparing_stmt) return SQLITE_OK;
    /* A SAVEPOINT or RELEASE inside BEGIN IMMEDIATE does not undo any
     * preupdate callbacks. Only a rollback can discard earlier row changes.
     * Unknown controls and failed statements still require reconciliation. */
    if (action == SQLITE_TRANSACTION ||
        (action == SQLITE_SAVEPOINT &&
         (!arg1 || (!ascii_eq_ci(arg1, "BEGIN") && !ascii_eq_ci(arg1, "RELEASE")))))
        conn->preparing_stmt->tx_control = true;
    if (action == SQLITE_READ || action == SQLITE_INSERT || action == SQLITE_UPDATE || action == SQLITE_DELETE) {
        if (arg1 && strncmp(arg1, "sqlite_", 7) != 0 && (!db_name || strcmp(db_name, "main") == 0)) {
            if (!str_list_add_unique(&conn->preparing_stmt->touched_tables, arg1))
                conn->preparing_stmt->tables_incomplete = true;
        }
    } else if (action == SQLITE_PRAGMA && arg2 != NULL) {
        /* A write PRAGMA (e.g. user_version=N) can mutate header metadata
         * without bumping schema_version; invalidate cached versions. */
        conn->preparing_stmt->saw_pragma_write = true;
    } else if (action == SQLITE_CREATE_TABLE || action == SQLITE_DROP_TABLE || action == SQLITE_ALTER_TABLE ||
               action == SQLITE_CREATE_INDEX || action == SQLITE_DROP_INDEX ||
               action == SQLITE_CREATE_TRIGGER || action == SQLITE_DROP_TRIGGER) {
        conn->preparing_stmt->saw_ddl = true;
        if (action == SQLITE_DROP_TABLE || action == SQLITE_ALTER_TABLE)
            conn->preparing_stmt->destructive_ddl = true;
    }
    return SQLITE_OK;
}

/* Reserve for the previous successful snapshot size up front, up to 16 KiB.
 * Keep no snapshot bytes. If the hint cannot be satisfied, incremental
 * growth still gets a chance. A size hint must never trigger truncation. */
enum { RECORD_HINT_MAX = 16 * 1024 };
static void reserve_snapshot(v1_conn_t *conn, byte_buf_t *empty, size_t hint) {
    /* Borrow exactly once, after validating the schema. The connection
     * mutex covers serialization and the synchronous recorder callback.
     * buf_reserve checks the current limit before using spare capacity. */
    empty->data = conn->queries.scratch.data;
    empty->cap = conn->queries.scratch.cap;
    conn->queries.scratch = (byte_buf_t){0};
    if (empty->limit && empty->cap > empty->limit) {
        free(empty->data);
        empty->data = NULL;
        empty->cap = 0;
    }
    if (hint > RECORD_HINT_MAX) hint = RECORD_HINT_MAX;
    if (empty->limit && hint > empty->limit) hint = empty->limit;
    if (hint > 128u) (void)buf_reserve(empty, hint);
}

static void release_snapshot(v1_conn_t *conn, byte_buf_t *buf) {
    /* Never pin a large snapshot or reuse partially serialized data.
     * A later small observation can start again at the normal minimum. */
    if (buf->data && buf->cap <= RECORD_HINT_MAX && !buf->truncated) {
        memset(buf->data, 0, buf->len);
        if (conn->queries.scratch.data && conn->queries.scratch.data != buf->data) {
            free(conn->queries.scratch.data);
        }
        conn->queries.scratch = (byte_buf_t){.data = buf->data, .cap = buf->cap};
    } else {
        free(buf->data);
    }
    *buf = (byte_buf_t){0};
}

/* Only real, ordinary rowid tables are eligible. Hidden/generated columns,
 * shadowed rowids and WITHOUT ROWID schemas keep the original full scan. */
static bool supports_row_changes(v1_conn_t *conn, const char *name) {
    sqlite3 *db = conn->raw;
    sqlite3_stmt *stmt = NULL;
    bool ok = sqlite3_prepare_v2(db,
        "SELECT x.name,x.hidden,x.type,x.pk FROM pragma_table_list t,pragma_table_xinfo(?1,'main') x "
        "WHERE t.schema='main' AND t.name=?1 AND t.type='table' AND t.wr=0",
        -1, &stmt, NULL) == SQLITE_OK &&
        sqlite3_bind_text(stmt, 1, name, -1, SQLITE_STATIC) == SQLITE_OK;
    int step = SQLITE_ERROR;
    bool found = false;
    while (ok && (step = sqlite3_step(stmt)) == SQLITE_ROW) {
        const char *column = (const char *)sqlite3_column_text(stmt, 0);
        const char *type = (const char *)sqlite3_column_text(stmt, 2);
        found = true;
        ok = column && type && !sqlite3_column_int(stmt, 1) && !ascii_eq_ci(column, "rowid") &&
             !(sqlite3_column_int(stmt, 3) && ascii_eq_ci(type, "blob")) &&
             (!conn->public_column || conn->public_column(column));
    }
    ok = ok && found && step == SQLITE_DONE;
    sqlite3_finalize(stmt);
    return ok;
}

static void begin_delta(v1_conn_t *conn, v1_tx_t *tx) {
    record_queries_t *q = &conn->queries;
    uint64_t version = 0;
    /* BEGIN IMMEDIATE already holds the writer lock. data_version changes
     * for commits on other connections, never for our own commits. */
    int rc = query_u64_pragma(conn, "PRAGMA data_version;", &version);
    bool external = q->observed && version != q->data_version;
    bool ddl = q->observed && tx->schema_version != q->schema_version;
    if (external || ddl || rc != SLIME_DB_OK || q->stale) {
        clear_record_scans(q);
        if (external || ddl || rc != SLIME_DB_OK) {
            emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_BEGIN_TX, tx->self_h, 0,
                       rc, conn->last_sqlite_ext_err, 0, true, tx->schema_version, 0, 0,
                       rc != SLIME_DB_OK ? "data_version_unavailable" :
                       external ? "external_database_change" : "schema_changed", NULL, 0);
            clear_conn_err(conn);
        }
    }
    q->observed = rc == SLIME_DB_OK;
    q->stale = !q->observed;
    q->data_version = version;
    q->schema_version = tx->schema_version;
    for (size_t i = 0; i < RECORD_SCAN_SLOTS; ++i) {
        q->scans[i].changes.len = 0;
        q->scans[i].changes.truncated = false;
        q->scans[i].entries = 0;
    }
}

static record_scan_t *find_scan_idx(record_queries_t *q, const char *table, size_t *out_idx) {
    for (size_t i = 0; i < RECORD_SCAN_SLOTS; ++i) {
        if (q->scans[i].table && !strcmp(q->scans[i].table, table)) {
            if (out_idx) *out_idx = i;
            return &q->scans[i];
        }
    }
    return NULL;
}

static record_scan_t *find_scan(record_queries_t *q, const char *table) {
    return find_scan_idx(q, table, NULL);
}

#ifdef SLIME_PREUPDATE
static bool record_row(sqlite3 *db, record_scan_t *scan, sqlite3_int64 id, bool old) {
    byte_buf_t *buf = &scan->changes;
    int n = sqlite3_preupdate_count(db);
    if (n != sqlite3_column_count(scan->stmt) - 1 || scan->entries == UINT32_MAX ||
        !buf_reserve(buf, 9u)) return false;
    buf->data[buf->len++] = old ? 1 : 2;
    write_u64_le(buf->data + buf->len, (uint64_t)id);
    buf->len += 8u;
    for (int i = 0; i < n; ++i) {
        sqlite3_value *v = NULL;
        int rc = old ? sqlite3_preupdate_old(db, i, &v) : sqlite3_preupdate_new(db, i, &v);
        if (rc != SQLITE_OK || !v) return false;
        int type = sqlite3_value_type(v);
        if (type == SQLITE_NULL) {
            if (!buf_push_u8(buf, SLIME_DB_VAL_NULL)) return false;
        } else if (type == SQLITE_INTEGER || type == SQLITE_FLOAT) {
            if (!buf_reserve(buf, 9u)) return false;
            uint8_t *cell = buf->data + buf->len;
            uint64_t bits;
            if (type == SQLITE_INTEGER) {
                cell[0] = SLIME_DB_VAL_I64;
                bits = (uint64_t)sqlite3_value_int64(v);
            } else {
                cell[0] = SLIME_DB_VAL_F64;
                double d = sqlite3_value_double(v);
                memcpy(&bits, &d, sizeof(bits));
            }
            write_u64_le(cell + 1, bits);
            buf->len += 9u;
        } else {
            bool text = type == SQLITE_TEXT;
            const void *p = text ? sqlite3_value_text(v) : sqlite3_value_blob(v);
            int len = sqlite3_value_bytes(v);
            if ((!p && (len || text || sqlite3_errcode(db) == SQLITE_NOMEM)) ||
                !buf_reserve(buf, 5u + (size_t)len)) return false;
            uint8_t *cell = buf->data + buf->len;
            cell[0] = text ? SLIME_DB_VAL_TEXT : SLIME_DB_VAL_BLOB;
            write_u32_le(cell + 1, (uint32_t)len);
            if (len) memcpy(cell + 5, p, (size_t)len);
            buf->len += 5u + (size_t)len;
        }
    }
    ++scan->entries;
    return true;
}

static void record_change(void *ctx, sqlite3 *db, int op, const char *schema,
                          const char *table, sqlite3_int64 before, sqlite3_int64 after) {
    v1_conn_t *conn = ctx;
    if (conn->record_full() || strcmp(schema, "main") || !strncmp(table, "sqlite_", 7)) return;
    v1_tx_t *tx = conn->active_tx;
    record_queries_t *q = &conn->queries;
    if (!tx) {
        q->stale = true;
        return;
    }
    if (tx->reconcile || q->stale) return;
    size_t scan_idx = 0;
    record_scan_t *scan = find_scan_idx(q, table, &scan_idx);
    if (!(scan && (tx->captured_mask & (uint8_t)(1u << scan_idx))) &&
        !str_list_contains(&tx->captured_tables, table)) {
        tx->untracked_write = true;
        q->stale = true;
        return;
    }
    if (!scan || !scan->baseline) return;
    size_t prev = scan->changes.len;
    if (conn->max_prestate_bytes) {
        if (tx->change_bytes >= conn->max_prestate_bytes) {
            tx->reconcile = true;
            return;
        }
        scan->changes.limit = conn->max_prestate_bytes - tx->change_bytes + prev;
    }
    /* Updates are consecutive remove/put operations, including rowid changes.
     * SQLite may discard statement-local effects later. In that case the
     * commit path reconciles against the database instead of using this log. */
    if ((op != SQLITE_INSERT && !record_row(db, scan, before, true)) ||
        (op != SQLITE_DELETE && !record_row(db, scan, after, false))) tx->reconcile = true;
    tx->change_bytes += scan->changes.len - prev;
}
#endif

static int record_scan(v1_conn_t *conn, const char *table, record_scan_t **out) {
    record_queries_t *q = &conn->queries;
    *out = find_scan(q, table);
    if (*out) return SQLITE_OK;
    bool rowids = q->delta_enabled && !q->stale && supports_row_changes(conn, table);
    char *sql = sqlite3_mprintf(rowids ? "SELECT rowid,* FROM main.\"%w\" ORDER BY rowid;"
                                      : "SELECT * FROM main.\"%w\";", table);
    if (!sql) return SQLITE_NOMEM;
    sqlite3_stmt *stmt = NULL;
    int rc = sqlite3_prepare_v2(conn->raw, sql, -1, &stmt, NULL);
    sqlite3_free(sql);
    if (rc != SQLITE_OK) return rc;
    char *key = sqlite3_mprintf("%s", table);
    if (!key) {
        sqlite3_finalize(stmt);
        return SQLITE_NOMEM;
    }
    record_scan_t *slot = &q->scans[q->next];
    size_t evicted_idx = q->next;
    q->next = (q->next + 1) % RECORD_SCAN_SLOTS;
    if (conn->active_tx && (conn->active_tx->captured_mask & (uint8_t)(1u << evicted_idx))) {
        if (q->scans[evicted_idx].table &&
            !str_list_add_unique(&conn->active_tx->captured_tables, q->scans[evicted_idx].table)) {
            conn->active_tx->prestate_incomplete = true;
        }
        conn->active_tx->captured_mask &= (uint8_t)~(1u << evicted_idx);
    }
    release_scan(slot);
    *slot = (record_scan_t){.table = key, .stmt = stmt, .rowids = rowids};
    *out = slot;
    return SQLITE_OK;
}

static int serialize_table_slmp(
    v1_conn_t *conn, const char *table, const char *ddl, size_t ddl_len,
    uint64_t schema_ver, uint64_t user_ver, byte_buf_t *out_buf, uint32_t *out_rows) {
    *out_rows = 0u;
    record_scan_t *scan;
    int prc = record_scan(conn, table, &scan);
    if (prc != SQLITE_OK) return prc;
    sqlite3_stmt *ds = scan->stmt;
    bool prestate = out_buf->len == 0;
    bool delta = scan->rowids && !conn->queries.stale && !conn->active_tx->reconcile &&
                 schema_ver == conn->queries.schema_version && (prestate || scan->baseline);
    bool scan_rows = !delta || (prestate && !scan->baseline);
    if (!delta) scan->baseline = false;
    /* sqlite3_prepare_v2 statements recompile on the first step after a
     * schema change. Only then are column count and names current, even
     * when a replacement table is empty. */
    int step_rc = scan_rows ? sqlite3_step(ds) : SQLITE_DONE;
    if (step_rc != SQLITE_ROW && step_rc != SQLITE_DONE) {
        sqlite3_reset(ds);
        return step_rc;
    }

    int offset = scan->rowids ? 1 : 0;
    uint32_t col_count = (uint32_t)(sqlite3_column_count(ds) - offset);
    size_t tlen = strlen(table);
    if (tlen > UINT16_MAX || ddl_len > UINT32_MAX) {
        sqlite3_reset(ds);
        return SQLITE_TOOBIG;
    }
    /* Borrow scratch before the ref_tpl fast path so repeated SLMP v2 ref
     * prestates reuse conn->queries.scratch instead of allocating and leaking. */
    if (prestate) reserve_snapshot(conn, out_buf, scan->prestate_hint);
    size_t hdr_start = out_buf->len;
    if (delta && prestate && !scan_rows && scan->ref_tpl.len > 0u &&
        scan->ref_schema_ver == schema_ver && scan->ref_ddl_len == ddl_len) {
        if (!buf_push(out_buf, scan->ref_tpl.data, scan->ref_tpl.len)) {
            return out_buf->truncated ? SQLITE_TOOBIG : SQLITE_NOMEM;
        }
        write_u64_le(out_buf->data + hdr_start + 17u, schema_ver);
        write_u64_le(out_buf->data + hdr_start + 25u, user_ver);
        scan->prestate_hint = out_buf->len;
        scan->baseline = true;
        *out_rows = 0u;
        return SQLITE_OK;
    }
    bool ok = buf_push(out_buf, "SLMP", 4u);
    ok = ok && buf_push_u32_le(out_buf, delta ? 2u : 1u);
    if (delta) {
        ok = ok && buf_push_u64_le(out_buf, conn->self_h);
        ok = ok && buf_push_u8(out_buf, !prestate ? 2u : scan_rows ? 0u : 1u);
    }
    ok = ok && buf_push_u64_le(out_buf, schema_ver);
    ok = ok && buf_push_u64_le(out_buf, user_ver);
    ok = ok && buf_push_u16_le(out_buf, (uint16_t)tlen);
    ok = ok && buf_push(out_buf, table, tlen);
    ok = ok && buf_push_u32_le(out_buf, (uint32_t)ddl_len);
    if (ddl_len > 0u) ok = ok && buf_push(out_buf, ddl, ddl_len);
    size_t row_count_pos = 0u;
    bool used_cached_cols = delta && !scan_rows && scan->cols_tpl.len >= 8u &&
                            scan->cols_schema_ver == schema_ver;
    if (used_cached_cols) {
        row_count_pos = out_buf->len + 4u;
        ok = ok && buf_push(out_buf, scan->cols_tpl.data, scan->cols_tpl.len);
    } else {
        size_t cols_start = out_buf->len;
        ok = ok && buf_push_u32_le(out_buf, col_count);
        row_count_pos = out_buf->len;
        ok = ok && buf_push_u32_le(out_buf, 0u);
        for (uint32_t c = 0u; ok && c < col_count; ++c) {
            const char *cn = sqlite3_column_name(ds, (int)c + offset);
            size_t cnlen = cn ? strlen(cn) : 0u;
            if (!cn || cnlen > UINT16_MAX) {
                int err = cn ? SQLITE_TOOBIG : SQLITE_NOMEM;
                sqlite3_reset(ds);
                return err;
            }
            ok = buf_push_u16_le(out_buf, (uint16_t)cnlen) && buf_push(out_buf, cn, cnlen);
        }
        if (ok && delta) {
            size_t clen = out_buf->len - cols_start;
            scan->cols_tpl.len = 0u;
            if (buf_push(&scan->cols_tpl, out_buf->data + cols_start, clen)) {
                scan->cols_schema_ver = schema_ver;
            } else {
                free(scan->cols_tpl.data);
                scan->cols_tpl = (byte_buf_t){0};
            }
        }
    }
    if (ok && delta && prestate && !scan_rows &&
        (scan->ref_tpl.len == 0u || scan->ref_schema_ver != schema_ver || scan->ref_ddl_len != ddl_len)) {
        size_t hlen = out_buf->len - hdr_start;
        scan->ref_tpl.len = 0u;
        if (buf_push(&scan->ref_tpl, out_buf->data + hdr_start, hlen)) {
            scan->ref_ddl_len = ddl_len;
            scan->ref_schema_ver = schema_ver;
        } else {
            free(scan->ref_tpl.data);
            scan->ref_tpl = (byte_buf_t){0};
        }
    }

    uint32_t row_count = 0u;
    if (delta && !prestate) {
        row_count = scan->entries;
        ok = ok && buf_push(out_buf, scan->changes.data, scan->changes.len);
    }
    while (ok && step_rc == SQLITE_ROW) {
        if (delta)
            ok = buf_push_u8(out_buf, 0) && buf_push_u64_le(out_buf, (uint64_t)sqlite3_column_int64(ds, 0));
        for (uint32_t c = 0u; ok && c < col_count; ++c) {
            int ct = sqlite3_column_type(ds, (int)c + offset);
            if (ct == SQLITE_NULL) {
                ok = buf_push_u8(out_buf, (uint8_t)SLIME_DB_VAL_NULL);
            } else if (ct == SQLITE_INTEGER || ct == SQLITE_FLOAT) {
                /* Reserve a whole cell once, including the tag. */
                ok = buf_reserve(out_buf, 9u);
                if (!ok) break;
                uint8_t *cell = out_buf->data + out_buf->len;
                uint64_t bits;
                if (ct == SQLITE_INTEGER) {
                    cell[0] = SLIME_DB_VAL_I64;
                    bits = (uint64_t)sqlite3_column_int64(ds, (int)c + offset);
                } else {
                    cell[0] = SLIME_DB_VAL_F64;
                    double d = sqlite3_column_double(ds, (int)c + offset);
                    memcpy(&bits, &d, sizeof(bits));
                }
                write_u64_le(cell + 1, bits);
                out_buf->len += 9u;
            } else {
                bool text = ct == SQLITE_TEXT;
                const uint8_t *p = text ? sqlite3_column_text(ds, (int)c + offset) : sqlite3_column_blob(ds, (int)c + offset);
                if (!p && (text || sqlite3_errcode(conn->raw) == SQLITE_NOMEM)) {
                    sqlite3_reset(ds);
                    return SQLITE_NOMEM;
                }
                size_t n = (size_t)sqlite3_column_bytes(ds, (int)c + offset);
                ok = (n == 0u || p) && buf_reserve(out_buf, 5u + n);
                if (!ok) break;
                uint8_t *cell = out_buf->data + out_buf->len;
                cell[0] = text ? SLIME_DB_VAL_TEXT : SLIME_DB_VAL_BLOB;
                write_u32_le(cell + 1, (uint32_t)n);
                if (n) memcpy(cell + 5, p, n);
                out_buf->len += 5u + n;
            }
        }
        if (ok) {
            if (row_count == UINT32_MAX) {
                sqlite3_reset(ds);
                return SQLITE_TOOBIG;
            }
            row_count += 1u;
            step_rc = sqlite3_step(ds);
        }
    }
    sqlite3_reset(ds);
    if (!ok) return out_buf->truncated ? SQLITE_TOOBIG : SQLITE_NOMEM;
    if (step_rc != SQLITE_DONE) return step_rc;
    write_u32_le(out_buf->data + row_count_pos, row_count);
    if (prestate) {
        scan->prestate_hint = out_buf->len;
        scan->baseline = delta;
    }
    *out_rows = row_count;
    return SQLITE_OK;
}

static bool version_deny_armed(const v1_conn_t *conn) {
#ifdef SLIME_STORE_FAULT_INJECT
    return conn->deny_version_once != NULL;
#else
    (void)conn;
    return false;
#endif
}

static void capture_table_prestate(v1_conn_t *conn, v1_tx_t *tx, const char *table, bool is_ddl) {
    if (!conn->recorder_cb) return;
    size_t scan_idx = 0;
    record_scan_t *cached = find_scan_idx(&conn->queries, table, &scan_idx);
    if ((cached && (tx->captured_mask & (uint8_t)(1u << scan_idx))) ||
        str_list_contains(&tx->captured_tables, table)) return;

    if (conn->record_full && conn->record_full()) {
        /* Preserve one dropped prestate event per touched table, without
         * running any SQL or copying any cell data. */
        bool added = cached
            ? ((tx->captured_mask |= (uint8_t)(1u << scan_idx)), true)
            : str_list_add_unique(&tx->captured_tables, table);
        if (added) {
            emit_event(conn, SLIME_STORE_EV_TX_PRESTATE, SLIME_DB_OP_EXEC, tx->self_h, 0,
                       SLIME_DB_OK, SQLITE_OK, 0, false, 0, 0, 0, table, NULL, 0);
        }
        return;
    }
    conn->in_prestate = true;
    /* Reuse cached schema_version and user_version while holding the writer
     * lock with no DDL/pragma writes and no fault-injected version denial. */
    bool deny_armed = version_deny_armed(conn);
    uint64_t schema_ver = 0ULL, user_ver = 0ULL;
    int err = SLIME_DB_OK;
    if (!deny_armed && tx->versions_valid && !tx->reconcile && !conn->queries.stale) {
        schema_ver = tx->schema_version;
        user_ver = tx->user_version;
    } else {
        err = query_u64_pragma(conn, "PRAGMA schema_version;", &schema_ver);
        if (err == SLIME_DB_OK) err = query_u64_pragma(conn, "PRAGMA user_version;", &user_ver);
        if (err == SLIME_DB_OK && !deny_armed && !tx->reconcile && !conn->queries.stale &&
            schema_ver == tx->schema_version) {
            tx->user_version = user_ver;
            tx->versions_valid = true;
            conn->queries.user_version = user_ver;
            conn->queries.user_observed = true;
        }
    }

    /* Reuse cached DDL when schema_version is unchanged on this connection.
     * Keep fresh sqlite_master lookup after DDL, staleness, or cache miss. */
    sqlite3_stmt *ms = NULL;
    const char *ddl = NULL;
    size_t ddl_len = 0;
    int rc = SQLITE_OK;
    bool using_cached_ddl = cached && cached->ddl && !is_ddl && !tx->reconcile &&
                            !conn->queries.stale && err == SLIME_DB_OK &&
                            cached->ddl_schema_version == schema_ver;
    if (using_cached_ddl) {
        ddl = cached->ddl;
        ddl_len = cached->ddl_len;
    } else {
        sqlite3_stmt **slot = &conn->queries.ddl;
        if (!*slot) {
            rc = sqlite3_prepare_v2(conn->raw,
                "SELECT sql FROM main.sqlite_master WHERE type='table' AND name=?1;", -1, slot, NULL);
        }
        ms = *slot;
        if (rc == SQLITE_OK) rc = sqlite3_bind_text(ms, 1, table, -1, SQLITE_STATIC);
        if (rc == SQLITE_OK) rc = sqlite3_step(ms);
        if (rc == SQLITE_ROW) {
            ddl = (const char *)sqlite3_column_text(ms, 0);
            if (!ddl) rc = SQLITE_NOMEM;
            else ddl_len = (size_t)sqlite3_column_bytes(ms, 0);
        }
    }
    bool skip = !using_cached_ddl && is_ddl && rc == SQLITE_DONE;
    if ((using_cached_ddl || rc == SQLITE_ROW || rc == SQLITE_DONE) && !skip) {
        if (cached) {
            tx->captured_mask |= (uint8_t)(1u << scan_idx);
            rc = SQLITE_OK;
        } else {
            rc = str_list_add_unique(&tx->captured_tables, table) ? SQLITE_OK : SQLITE_NOMEM;
        }
    }
    if (rc != SQLITE_OK) {
        if (ms) {
            sqlite3_reset(ms);
            sqlite3_clear_bindings(ms);
        }
        conn->in_prestate = false;
        if (skip) return;
        tx->prestate_incomplete = true;
        emit_event(conn, SLIME_STORE_EV_RECORD_GAP, 0u, tx->self_h, 0ULL,
                   SLIME_DB_ERR_OTHER, rc, 0u, true, tx->schema_version, 0ULL, 0ULL,
                   rc == SQLITE_NOMEM ? "prestate_oom" : "prestate_schema", NULL, 0u);
        return;
    }
    if (err != SLIME_DB_OK) {
        /* Zero is a valid version. Never serialize it for a failed read. */
        if (ms) {
            sqlite3_reset(ms);
            sqlite3_clear_bindings(ms);
        }
        conn->in_prestate = false;
        tx->prestate_incomplete = true;
        emit_event(conn, SLIME_STORE_EV_RECORD_GAP, 0u, tx->self_h, 0ULL,
                   err, conn->last_sqlite_ext_err, 0u, true, schema_ver, user_ver, 0ULL,
                   "prestate_version_unavailable", NULL, 0u);
        clear_conn_err(conn);
        return;
    }

    size_t rem_limit = 0u;
    if (conn->max_prestate_bytes > 0u) {
        rem_limit = (tx->prestate_bytes_used >= conn->max_prestate_bytes)
            ? 1u : (conn->max_prestate_bytes - tx->prestate_bytes_used);
    }
    byte_buf_t buf = {.limit = rem_limit};
    uint32_t row_count = 0u;
    int ser_rc = serialize_table_slmp(
        conn, table, ddl, ddl_len, schema_ver, user_ver, &buf, &row_count);
    /* Populate cached DDL on the scan slot after first successful read. */
    if (ser_rc == SQLITE_OK && !using_cached_ddl && ddl && !conn->queries.stale && !tx->reconcile) {
        size_t sidx = 0;
        record_scan_t *scan = find_scan_idx(&conn->queries, table, &sidx);
        if (scan) {
            tx->captured_mask |= (uint8_t)(1u << sidx);
            char *copy = (char *)slime_store_malloc(ddl_len + 1u);
            if (copy) {
                memcpy(copy, ddl, ddl_len);
                copy[ddl_len] = '\0';
                free(scan->ddl);
                scan->ddl = copy;
                scan->ddl_len = ddl_len;
                scan->ddl_schema_version = schema_ver;
            }
        }
    }
    if (ms) {
        sqlite3_reset(ms);
        sqlite3_clear_bindings(ms);
    }
    conn->in_prestate = false;

    if (ser_rc != SQLITE_OK) {
        free(buf.data);
        tx->prestate_incomplete = true;
        emit_event(conn, SLIME_STORE_EV_RECORD_GAP, 0u, tx->self_h, 0ULL,
                   buf.truncated ? SLIME_DB_ERR_RANGE : SLIME_DB_ERR_IO, ser_rc, 0u, true,
                   schema_ver, user_ver, 0ULL,
                   buf.truncated ? "prestate_byte_limit_exceeded" : table, NULL, 0u);
        return;
    }

    conn->queries.has_history = true;
    tx->prestate_bytes_used += buf.len;
    emit_event(conn, SLIME_STORE_EV_TX_PRESTATE, SLIME_DB_OP_EXEC, tx->self_h, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, schema_ver, user_ver, row_count,
               table, buf.data, buf.len);
    release_snapshot(conn, &buf);
}

/* Serialize directly into the bounded SLMB so the header and every table
 * length prefix consume the same budget as the nested SLMP records. */
static int write_commit_batch(v1_conn_t *conn, const v1_tx_t *tx, byte_buf_t *batch,
                              uint64_t schema_ver, uint64_t user_ver) {
    if (!buf_push(batch, "SLMB", 4u) || !buf_push_u32_le(batch, 0u)) {
        return batch->truncated ? SQLITE_TOOBIG : SQLITE_NOMEM;
    }
    uint32_t emitted = 0u;
    for (size_t i = 0; i < RECORD_SCAN_SLOTS; ++i) {
        if (!(tx->captured_mask & (uint8_t)(1u << i))) continue;
        const char *name = conn->queries.scans[i].table;
        if (!name) continue;
        size_t pos = batch->len;
        if (!buf_push_u32_le(batch, 0)) return batch->truncated ? SQLITE_TOOBIG : SQLITE_NOMEM;
        uint32_t rows;
        int rc = serialize_table_slmp(conn, name, NULL, 0, schema_ver, user_ver, batch, &rows);
        if (rc != SQLITE_OK) return rc;
        size_t len = batch->len - pos - 4;
        if (len > UINT32_MAX) return SQLITE_TOOBIG;
        write_u32_le(batch->data + pos, (uint32_t)len);
        emitted++;
    }
    for (size_t i = 0; i < tx->captured_tables.count; ++i) {
        const char *name = tx->captured_tables.items[i];
        size_t idx = 0;
        if (find_scan_idx(&conn->queries, name, &idx) && (tx->captured_mask & (uint8_t)(1u << idx)))
            continue;
        size_t pos = batch->len;
        if (!buf_push_u32_le(batch, 0)) return batch->truncated ? SQLITE_TOOBIG : SQLITE_NOMEM;
        uint32_t rows;
        int rc = serialize_table_slmp(conn, name, NULL, 0, schema_ver, user_ver, batch, &rows);
        if (rc != SQLITE_OK) return rc;
        size_t len = batch->len - pos - 4;
        if (len > UINT32_MAX) return SQLITE_TOOBIG;
        write_u32_le(batch->data + pos, (uint32_t)len);
        emitted++;
    }
    write_u32_le(batch->data + 4u, emitted);
    return SQLITE_OK;
}

static void capture_tx_commit_snapshot(v1_conn_t *conn, v1_tx_t *tx, byte_buf_t *batch) {
    if (!conn->recorder_cb) return;
    if (tx->untracked_write)
        emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_COMMIT, tx->self_h, 0,
                   SLIME_DB_OK, SQLITE_OK, 0, true, tx->schema_version, 0, 0,
                   "untracked_table_write", NULL, 0);
    if (conn->record_full && conn->record_full()) return;
    if (!tx->captured_tables.count && !tx->captured_mask) {
        /* CREATE TABLE by itself has no prestate. Observe its new cookie
         * before COMMIT, just as for a bootstrap transaction with seeds. */
        if (tx->reconcile && conn->queries.delta_enabled) {
            int rc = query_u64_pragma(conn, "PRAGMA schema_version;", &tx->intent_schema);
            if (rc != SLIME_DB_OK) {
                emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_COMMIT, tx->self_h, 0,
                           rc, conn->last_sqlite_ext_err, 0, true, tx->schema_version, 0, 0,
                           "commit_snapshot_version_unavailable", NULL, 0);
                clear_conn_err(conn);
            }
        }
        return;
    }
    conn->in_prestate = true;
    batch->limit = conn->max_prestate_bytes;
    uint64_t schema_ver = 0, user_ver = 0;
    int err = SLIME_DB_OK;
    if (!version_deny_armed(conn) && tx->versions_valid && !tx->reconcile && !conn->queries.stale) {
        schema_ver = tx->schema_version;
        user_ver = tx->user_version;
    } else {
        err = query_u64_pragma(conn, "PRAGMA schema_version;", &schema_ver);
        if (err == SLIME_DB_OK) err = query_u64_pragma(conn, "PRAGMA user_version;", &user_ver);
    }
    int rc = conn->last_sqlite_ext_err;
    const char *reason = "commit_snapshot_version_unavailable";
    if (err == SLIME_DB_OK) {
        tx->intent_schema = schema_ver;
        reserve_snapshot(conn, batch, conn->queries.commit_hint);
        rc = write_commit_batch(conn, tx, batch, schema_ver, user_ver);
        if (rc == SQLITE_OK) conn->queries.commit_hint = batch->len;
        err = map_sqlite_err(rc, false, false);
        if (batch->truncated) {
            err = SLIME_DB_ERR_RANGE;
            reason = "commit_snapshot_byte_limit_exceeded";
        } else if (rc == SQLITE_NOMEM) reason = "commit_snapshot_oom";
        else if (rc == SQLITE_ERROR) reason = "commit_snapshot_table_unavailable";
        else if (rc == SQLITE_TOOBIG) reason = "commit_snapshot_size_overflow";
        else reason = "commit_snapshot_serialization_failed";
    }
    conn->in_prestate = false;
    if (err == SLIME_DB_OK) return;

    /* An omitted table must never look like a complete commit. Report the
     * evidence gap once, then allow SQLite to decide the actual outcome. */
    free(batch->data);
    *batch = (byte_buf_t){0};
    emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_COMMIT, tx->self_h, 0,
               err, rc, 0u, true, schema_ver, user_ver, 0, reason, NULL, 0);
    clear_conn_err(conn);
}

static void capture_stmt_prestate(v1_conn_t *conn, v1_stmt_t *stmt) {
    if (!conn->recorder_cb) return;
    if (stmt->saw_pragma_write) conn->queries.user_observed = false;
    if (!conn->active_tx) return;
    if (stmt->saw_pragma_write) {
        conn->active_tx->versions_valid = false;
        conn->active_tx->saw_pragma_write = true;
    }
    if (stmt->tx_control || stmt->saw_ddl) {
        conn->active_tx->reconcile = true;
        conn->active_tx->versions_valid = false;
    }
    if (stmt->destructive_ddl && conn->queries.delta_enabled)
        emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_EXEC, conn->active_tx_h, stmt->self_h,
                   SLIME_DB_OK, SQLITE_OK, 0, true, conn->active_tx->schema_version, 0, 0,
                   "table_schema_changed", NULL, 0);
    if (stmt->tables_incomplete) {
        /* Never deny the application's SQL on a recorder allocation failure.
         * Keep collecting any tables that were identified successfully. */
        conn->active_tx->prestate_incomplete = true;
        emit_event(conn, SLIME_STORE_EV_RECORD_GAP, 0u, conn->active_tx_h, stmt->self_h,
                   SLIME_DB_OK, SQLITE_OK, 0u, true, conn->active_tx->schema_version, 0ULL, 0ULL,
                   "prestate_tables_unavailable", NULL, 0u);
    }
    for (size_t i = 0u; i < stmt->touched_tables.count; ++i) {
        capture_table_prestate(conn, conn->active_tx, stmt->touched_tables.items[i], stmt->saw_ddl);
    }
}

int slime_store_v1_set_recorder(
    slime_store_handle_t conn_h,
    slime_store_record_cb_t cb,
    void *ctx,
    size_t max_prestate_bytes
) {
    return slime_store_v1_set_native_recorder(conn_h, cb, ctx, max_prestate_bytes, NULL, NULL);
}

int slime_store_v1_set_native_recorder(
    slime_store_handle_t conn_h,
    slime_store_record_cb_t cb,
    void *ctx,
    size_t max_prestate_bytes,
    bool (*full)(void),
    bool (*public_column)(const char *)
) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    release_record_queries(conn);
#ifdef SLIME_PREUPDATE
    if (sqlite3_preupdate_hook && sqlite3_preupdate_count && sqlite3_preupdate_old && sqlite3_preupdate_new) {
        conn->queries.delta_enabled = cb && full;
        sqlite3_preupdate_hook(conn->raw, conn->queries.delta_enabled ? record_change : NULL, conn);
    }
#endif
#ifdef SLIME_STORE_FAULT_INJECT
    conn->deny_version_once = NULL;
#endif
    conn->record_full = full;
    conn->public_column = public_column;
    conn->recorder_cb = cb;
    conn->recorder_ctx = ctx;
    conn->max_prestate_bytes = max_prestate_bytes;
    sqlite3_set_authorizer(conn->raw, cb ? slime_authorizer_cb : NULL, cb ? conn : NULL);
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}
#else
#define emit_event(...) ((void)0)
#define emit_tx_end(...) ((void)0)
#define capture_stmt_prestate(c, s) ((void)0)
#endif

#ifdef SLIME_STORE_FAULT_INJECT
static bool take_fault(v1_conn_t *conn, uint32_t op_code, slime_store_fault_kind_t *out_fault) {
    if (!conn || conn->fault_kind == SLIME_STORE_FAULT_NONE) return false;
    if (conn->fault_target_op != 0u && conn->fault_target_op != op_code) return false;
    if (conn->fault_countdown > 0u) {
        conn->fault_countdown -= 1u;
        return false;
    }
    *out_fault = conn->fault_kind;
    if (!conn->fault_sticky) {
        conn->fault_kind = SLIME_STORE_FAULT_NONE;
        conn->fault_target_op = 0u;
    }
    return true;
}

static int apply_non_commit_fault(v1_conn_t *conn, uint32_t op_code) {
    slime_store_fault_kind_t f = SLIME_STORE_FAULT_NONE;
    if (!take_fault(conn, op_code, &f)) return SLIME_DB_OK;
    int err = SLIME_DB_ERR_OTHER;
    int ext = SQLITE_ERROR;
    const char *msg = "injected fault";
    switch (f) {
        case SLIME_STORE_FAULT_BUSY:
            err = conn->op_hit_deadline ? SLIME_DB_ERR_TIMED_OUT : SLIME_DB_ERR_BUSY;
            ext = SQLITE_BUSY;
            msg = "injected SQLITE_BUSY";
            break;
        case SLIME_STORE_FAULT_FULL:
            err = SLIME_DB_ERR_NO_SPACE;
            ext = SQLITE_FULL;
            msg = "injected SQLITE_FULL";
            break;
        case SLIME_STORE_FAULT_IOERR:
            err = SLIME_DB_ERR_IO;
            ext = SQLITE_IOERR_WRITE;
            msg = "injected SQLITE_IOERR";
            break;
        case SLIME_STORE_FAULT_SCHEMA_MISMATCH:
            err = SLIME_DB_ERR_SCHEMA_MISMATCH;
            ext = SQLITE_SCHEMA;
            msg = "injected schema mismatch";
            break;
        case SLIME_STORE_FAULT_FINALIZE_ERR:
            err = SLIME_DB_ERR_IO;
            ext = SQLITE_IOERR_CLOSE;
            msg = "injected finalize error";
            break;
        default:
            return SLIME_DB_OK;
    }
    set_conn_err(conn, err, ext, msg);
    return err;
}

static void fire_barrier(v1_conn_t *conn, slime_store_handle_t tx_h, const char *stage) {
    if (conn && conn->barrier_cb && stage) {
        conn->barrier_cb(conn->barrier_ctx, conn->self_h, tx_h, stage);
    }
}

int slime_store_v1_set_fault(
    slime_store_handle_t conn_h,
    slime_store_fault_kind_t fault,
    uint32_t target_op,
    uint32_t after_n,
    bool sticky
) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    conn->fault_kind = fault;
    conn->fault_target_op = target_op;
    conn->fault_countdown = after_n;
    conn->fault_sticky = sticky;
#ifdef SLIME_STORE_RECORDING
    if (fault == SLIME_STORE_FAULT_NONE) conn->deny_version_once = NULL;
#endif
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

#ifdef SLIME_STORE_RECORDING
int slime_store_v1_deny_next_version_read(slime_store_handle_t conn_h, bool user_version) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    if (!conn->recorder_cb) {
        rc = SLIME_DB_ERR_OTHER;
    } else {
        /* Reinstall the same authorizer so SQLite expires cached pragmas.
         * No global extension or access to a raw handle is required. */
        rc = map_sqlite_err(sqlite3_set_authorizer(conn->raw, slime_authorizer_cb, conn), false, false);
        if (rc == SLIME_DB_OK)
            conn->deny_version_once = user_version ? "user_version" : "schema_version";
    }
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return rc;
}
#endif

int slime_store_v1_clear_faults(slime_store_handle_t conn_h) {
    return slime_store_v1_set_fault(conn_h, SLIME_STORE_FAULT_NONE, 0u, 0u, false);
}

int slime_store_v1_set_barrier(
    slime_store_handle_t conn_h,
    slime_store_barrier_cb_t cb,
    void *ctx
) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    conn->barrier_cb = cb;
    conn->barrier_ctx = ctx;
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_barrier(slime_store_handle_t conn_h, slime_store_handle_t tx_h, const char *stage) {
    if (!stage) return SLIME_DB_ERR_INVALID_SQL;
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    slime_store_barrier_cb_t cb;
    void *ctx;
    pthread_mutex_lock(&conn->mu);
    cb = conn->barrier_cb;
    ctx = conn->barrier_ctx;
    pthread_mutex_unlock(&conn->mu);
    if (cb) cb(ctx, conn_h, tx_h, stage);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

void slime_store_v1_test_reset_fault_counters(void) {
    atomic_store(&g_test_alloc_serial, 0u);
    atomic_store(&g_test_alloc_fail_at, 0u);
    atomic_store(&g_test_sqlite_serial, 0u);
    atomic_store(&g_test_sqlite_fail_at, 0u);
    atomic_store(&g_test_handle_alloc_fail, false);
}

void slime_store_v1_test_fail_alloc_at(uint32_t call_index) {
    atomic_store(&g_test_alloc_serial, 0u);
    atomic_store(&g_test_alloc_fail_at, call_index);
}

void slime_store_v1_test_fail_sqlite_at(uint32_t call_index) {
    atomic_store(&g_test_sqlite_serial, 0u);
    atomic_store(&g_test_sqlite_fail_at, call_index);
}

void slime_store_v1_test_fail_next_handle_alloc(void) {
    atomic_store(&g_test_handle_alloc_fail, true);
}

uint32_t slime_store_v1_test_alloc_count(void) {
    return atomic_load(&g_test_alloc_serial);
}

uint32_t slime_store_v1_test_sqlite_count(void) {
    return atomic_load(&g_test_sqlite_serial);
}

int slime_store_v1_test_set_slot_gen(slime_store_handle_t handle, uint32_t next_gen) {
    uint32_t slot = handle_slot(handle);
    if (slot == 0u || next_gen == 0u) return SLIME_DB_ERR_STALE_HANDLE;
    pthread_mutex_lock(&g_handles_mu);
    if (slot >= g_slot_cap) {
        pthread_mutex_unlock(&g_handles_mu);
        return SLIME_DB_ERR_STALE_HANDLE;
    }
    g_slots[slot].gen = next_gen;
    pthread_mutex_unlock(&g_handles_mu);
    return SLIME_DB_OK;
}
#else
#define apply_non_commit_fault(c, op) (SLIME_DB_OK)
#define fire_barrier(c, tx, stage) ((void)0)
#endif

/* ============================================================================
 * Connection, Statement, ResultSet, and Transaction operations
 * ============================================================================ */

static int exec_pragma_checked(v1_conn_t *conn, const char *sql) {
    char *errmsg = NULL;
    int rc = sqlite3_exec(conn->raw, sql, NULL, NULL, &errmsg);
    if (rc != SQLITE_OK) {
        int mapped = map_sqlite_err(sqlite3_extended_errcode(conn->raw), conn->op_hit_deadline,
                                    atomic_load(&conn->cancelled));
        set_conn_err(conn, mapped, sqlite3_extended_errcode(conn->raw), errmsg ? errmsg : sqlite3_errmsg(conn->raw));
        if (errmsg) sqlite3_free(errmsg);
        return mapped;
    }
    if (errmsg) sqlite3_free(errmsg);
    return SLIME_DB_OK;
}

static int verify_journal_mode(v1_conn_t *conn) {
    sqlite3_stmt *s = NULL;
    int rc = sqlite3_prepare_v2(conn->raw, "PRAGMA journal_mode=WAL;", -1, &s, NULL);
    if (rc != SQLITE_OK) return record_sqlite_err(conn, rc);
    rc = sqlite3_step(s);
    if (rc != SQLITE_ROW) {
        int mapped = record_sqlite_err(conn, rc);
        sqlite3_finalize(s);
        return mapped;
    }
    const char *mode = (const char *)sqlite3_column_text(s, 0);
    bool ok = conn->is_memory ? ascii_eq_ci(mode, "memory") : ascii_eq_ci(mode, "wal");
    int frc = sqlite3_finalize(s);
    if (frc != SQLITE_OK) return record_sqlite_err(conn, frc);
    if (!ok) {
        set_conn_err(conn, SLIME_DB_ERR_IO, SQLITE_IOERR, "failed to enable WAL journal mode");
        return SLIME_DB_ERR_IO;
    }
    return SLIME_DB_OK;
}

static void stmt_list_add(v1_conn_t *conn, v1_stmt_t *stmt) {
    stmt->prev = NULL;
    stmt->next = conn->stmts_head;
    if (conn->stmts_head) conn->stmts_head->prev = stmt;
    conn->stmts_head = stmt;
    conn->active_stmts += 1u;
}

static void stmt_list_remove(v1_conn_t *conn, v1_stmt_t *stmt) {
    if (stmt->prev) stmt->prev->next = stmt->next;
    else if (conn->stmts_head == stmt) conn->stmts_head = stmt->next;
    if (stmt->next) stmt->next->prev = stmt->prev;
    stmt->prev = NULL;
    stmt->next = NULL;
    if (conn->active_stmts > 0u) conn->active_stmts -= 1u;
}

static int finalize_stmt_inner(v1_conn_t *conn, v1_stmt_t *stmt) {
    int rc = SLIME_DB_OK;
    if (stmt->raw) {
        int src = sqlite3_finalize(stmt->raw);
        stmt->raw = NULL;
        if (src != SQLITE_OK) {
            rc = record_sqlite_err(conn, src);
        }
    }
    stmt->closed = true;
    col_meta_release(stmt->col_meta);
    stmt->col_meta = NULL;
    stmt_list_remove(conn, stmt);
#ifdef SLIME_STORE_RECORDING
    str_list_free(&stmt->touched_tables);
#endif
    return rc;
}

static int cleanup_stmt_locked(v1_conn_t *conn, v1_stmt_t *stmt) {
    int rc = finalize_stmt_inner(conn, stmt);
    emit_event(conn, SLIME_STORE_EV_HANDLE_CLOSE, SLIME_DB_OP_FINALIZE, stmt->tx_h, stmt->self_h,
               rc, conn->last_sqlite_ext_err, 0, false, 0, 0, 0, "stmt", NULL, 0);
    return rc;
}

/* Every cell is initialized before cleanup can observe it. Destroying a row
 * frees only buffers recorded as TEXT/BLOB in that cell and then clears the
 * cell, so a second cleanup pass cannot double-free it. This handles both the
 * inline cell storage and a heap-allocated row. */
static void row_cells_init(owned_cell_t *row, uint32_t col_count) {
    if (row && col_count > 0u) memset(row, 0, (size_t)col_count * sizeof(*row));
}

static void row_cells_destroy(owned_cell_t *row, uint32_t col_count) {
    if (!row) return;
    for (uint32_t c = 0u; c < col_count; ++c) {
        if (row[c].type == SLIME_DB_VAL_TEXT || row[c].type == SLIME_DB_VAL_BLOB) {
            free(row[c].v.bytes.ptr);
        }
        row[c] = (owned_cell_t){0};
    }
}

/* Partial-row destruction for inline and allocated storage. The cell struct
 * records ownership of each TEXT/BLOB buffer, so freeing is exactly once. */
static void row_destroy(owned_cell_t *row, uint32_t col_count, bool inline_storage) {
    if (!row) return;
    row_cells_destroy(row, col_count);
    if (!inline_storage) free(row);
}

static void rows_free_inner(v1_rows_t *r) {
    if (!r) return;
    if (r->rows) {
        for (uint32_t i = 0u; i < r->row_count; ++i) {
            owned_cell_t *row = r->rows[i];
            row_destroy(row, r->col_count, row == r->inline_cells);
        }
        if (r->rows != r->inline_rows) free(r->rows);
    }
    col_meta_release(r->col_meta);
    free(r);
}

int slime_store_v1_open(const char *path, uint64_t busy_deadline_ns, slime_store_handle_t *out_conn) {
    if (!path || path[0] == '\0' || !out_conn) return SLIME_DB_ERR_INVALID_SQL;
    *out_conn = SLIME_STORE_HANDLE_INVALID;

    v1_conn_t *conn = (v1_conn_t *)slime_store_calloc(1, sizeof(*conn));
    if (!conn) return SLIME_DB_ERR_OTHER;
    if (pthread_mutex_init(&conn->mu, NULL) != 0) {
        free(conn);
        return SLIME_DB_ERR_OTHER;
    }
    conn->is_memory = strcmp(path, ":memory:") == 0;
    conn->busy_timeout_ms = SLIME_DEFAULT_BUSY_TIMEOUT_MS;
    conn->conn_deadline_ns = busy_deadline_ns;
    atomic_init(&conn->cancelled, false);
    arm_op_deadline(conn, busy_deadline_ns);

    int rc = sqlite3_open_v2(
        path,
        &conn->raw,
        SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOMUTEX,
        NULL
    );
    if (rc != SQLITE_OK) {
        int mapped = map_sqlite_err(conn->raw ? sqlite3_extended_errcode(conn->raw) : rc, false, false);
        if (conn->raw) sqlite3_close(conn->raw);
        pthread_mutex_destroy(&conn->mu);
        free(conn);
        return mapped;
    }

    sqlite3_extended_result_codes(conn->raw, 1);
    atomic_init(&conn->raw_atomic, conn->raw);
    sqlite3_busy_handler(conn->raw, slime_busy_cb, conn);
    sqlite3_progress_handler(conn->raw, 1000, slime_progress_cb, conn);

    if ((rc = verify_journal_mode(conn)) != SLIME_DB_OK ||
        (rc = exec_pragma_checked(conn, "PRAGMA synchronous = FULL;")) != SLIME_DB_OK ||
        (rc = exec_pragma_checked(conn, "PRAGMA foreign_keys = ON;")) != SLIME_DB_OK) {
        sqlite3_close(conn->raw);
        pthread_mutex_destroy(&conn->mu);
        free(conn);
        return rc;
    }

    uint64_t sync_mode = 0ULL, fk_mode = 0ULL;
    if ((rc = query_u64_pragma(conn, "PRAGMA synchronous;", &sync_mode)) != SLIME_DB_OK ||
        (rc = query_u64_pragma(conn, "PRAGMA foreign_keys;", &fk_mode)) != SLIME_DB_OK ||
        sync_mode != 2ULL || fk_mode != 1ULL) {
        sqlite3_close(conn->raw);
        pthread_mutex_destroy(&conn->mu);
        free(conn);
        return rc != SLIME_DB_OK ? rc : SLIME_DB_ERR_IO;
    }

    rc = handle_alloc(HK_CONN, conn, &conn->self_h);
    if (rc != SLIME_DB_OK) {
        sqlite3_close(conn->raw);
        pthread_mutex_destroy(&conn->mu);
        free(conn);
        return rc;
    }
    *out_conn = conn->self_h;
    emit_event(conn, SLIME_STORE_EV_HANDLE_OPEN, SLIME_DB_OP_OPEN, 0ULL, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, 0ULL, 0ULL, 0ULL, "conn", NULL, 0u);
    return SLIME_DB_OK;
}

int slime_store_v1_close(slime_store_handle_t conn_h) {
    void *p = NULL;
    int rc = handle_begin_close(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    if (conn->active_stmts > 0u || conn->active_tx != NULL) {
        set_conn_err(conn, SLIME_DB_ERR_ACTIVE_STMTS, SQLITE_BUSY,
                     "cannot close connection with active statements or transaction");
        pthread_mutex_unlock(&conn->mu);
        handle_abort_close(conn_h);
        return SLIME_DB_ERR_ACTIVE_STMTS;
    }
    release_record_queries(conn);
    int crc = sqlite3_close(conn->raw);
    if (crc != SQLITE_OK) {
        int mapped = record_sqlite_err(conn, crc);
        pthread_mutex_unlock(&conn->mu);
        handle_abort_close(conn_h);
        return mapped;
    }
    conn->raw = NULL;
    atomic_store(&conn->raw_atomic, NULL);
    emit_event(conn, SLIME_STORE_EV_HANDLE_CLOSE, SLIME_DB_OP_CLOSE, 0ULL, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, 0ULL, 0ULL, 0ULL, "conn", NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    pthread_mutex_destroy(&conn->mu);
    handle_finish_close(conn_h);
    free(conn);
    return SLIME_DB_OK;
}

int slime_store_v1_close_cleanup(
    slime_store_handle_t conn_h,
    uint32_t *out_finalized_stmts,
    bool *out_rolled_back_tx
) {
    if (out_finalized_stmts) *out_finalized_stmts = 0u;
    if (out_rolled_back_tx) *out_rolled_back_tx = false;

    void *p = NULL;
    int rc = handle_begin_close(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;

    int first_err = SLIME_DB_OK;
    uint32_t fin_count = 0u;
    bool did_rollback = false;

    /* Finalize all remaining statements belonging to this connection. */
    while (true) {
        pthread_mutex_lock(&conn->mu);
        v1_stmt_t *s = conn->stmts_head;
        slime_store_handle_t sh = s ? s->self_h : SLIME_STORE_HANDLE_INVALID;
        pthread_mutex_unlock(&conn->mu);
        if (!s) break;
        void *sp = NULL;
        if (handle_begin_close(sh, HK_STMT, &sp) == SLIME_DB_OK) {
            pthread_mutex_lock(&conn->mu);
            int frc = cleanup_stmt_locked(conn, (v1_stmt_t *)sp);
            if (frc != SLIME_DB_OK && first_err == SLIME_DB_OK) first_err = frc;
            fin_count += 1u;
            pthread_mutex_unlock(&conn->mu);
            handle_finish_close(sh);
            free(sp);
        }
    }

    /* Roll back any uncommitted active transaction. */
    pthread_mutex_lock(&conn->mu);
    slime_store_handle_t tx_h = conn->active_tx_h;
    pthread_mutex_unlock(&conn->mu);
    if (tx_h != SLIME_STORE_HANDLE_INVALID) {
        void *tp = NULL;
        if (handle_begin_close(tx_h, HK_TX, &tp) == SLIME_DB_OK) {
            v1_tx_t *tx = (v1_tx_t *)tp;
            pthread_mutex_lock(&conn->mu);
            int rrc = SLIME_DB_OK;
            if (conn->raw && !sqlite3_get_autocommit(conn->raw)) {
                rrc = exec_pragma_checked(conn, "ROLLBACK;");
                did_rollback = (rrc == SLIME_DB_OK);
                if (rrc != SLIME_DB_OK && first_err == SLIME_DB_OK) first_err = rrc;
            }
            emit_tx_end(conn, tx, SLIME_DB_OP_ROLLBACK, rrc, conn->last_sqlite_ext_err,
                        did_rollback ? SLIME_DB_OUTCOME_ROLLED_BACK : SLIME_DB_OUTCOME_UNCERTAIN,
                        0, "cleanup_rollback");
            conn->active_tx = NULL;
            conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
            tx->closed = true;
#ifdef SLIME_STORE_RECORDING
            str_list_free(&tx->captured_tables);
#endif
            pthread_mutex_unlock(&conn->mu);
            handle_finish_close(tx_h);
            free(tx);
        }
    }

    pthread_mutex_lock(&conn->mu);
    if (conn->raw) {
        release_record_queries(conn);
        int crc = sqlite3_close(conn->raw);
        if (crc != SQLITE_OK) {
            int mapped = record_sqlite_err(conn, crc);
            if (first_err == SLIME_DB_OK) first_err = mapped;
            /* Release handle unconditionally only if SQLite freed cleanly; otherwise v2 prevents leak. */
            sqlite3_close_v2(conn->raw);
        }
        conn->raw = NULL;
        atomic_store(&conn->raw_atomic, NULL);
    }
    emit_event(conn, SLIME_STORE_EV_HANDLE_CLOSE, SLIME_DB_OP_CLOSE, 0ULL, 0ULL,
               first_err, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, 0ULL, "conn_cleanup", NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    pthread_mutex_destroy(&conn->mu);
    handle_finish_close(conn_h);
    free(conn);

    if (out_finalized_stmts) *out_finalized_stmts = fin_count;
    if (out_rolled_back_tx) *out_rolled_back_tx = did_rollback;
    return first_err;
}

int slime_store_v1_set_busy_deadline(slime_store_handle_t conn_h, uint64_t deadline_ns) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    conn->conn_deadline_ns = deadline_ns;
    clear_conn_err(conn);
    emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_SET_BUSY_DEADLINE, conn->active_tx_h, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, 0ULL, 0ULL, deadline_ns, "set_busy_deadline", NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_set_busy_timeout_ms(slime_store_handle_t conn_h, uint32_t timeout_ms) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    conn->busy_timeout_ms = timeout_ms;
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_set_cancelled(slime_store_handle_t conn_h, bool cancelled) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    atomic_store(&conn->cancelled, cancelled);
    if (cancelled) {
        /* Interrupt immediately without blocking on conn->mu; handle_acquire guarantees conn->raw stays open. */
        sqlite3 *raw = atomic_load(&conn->raw_atomic);
        if (raw) sqlite3_interrupt(raw);
#ifdef SLIME_STORE_RECORDING
        pthread_mutex_lock(&conn->mu);
        emit_event(conn, SLIME_STORE_EV_CANCEL, 0u, conn->active_tx_h, 0ULL,
                   SLIME_DB_ERR_CANCELLED, SQLITE_INTERRUPT, 0u, false, 0ULL, 0ULL, 0ULL, "cancel", NULL, 0u);
        pthread_mutex_unlock(&conn->mu);
#endif
    }
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_schema_version(slime_store_handle_t conn_h, uint64_t *out_version) {
    if (!out_version) return SLIME_DB_ERR_RANGE;
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    rc = apply_non_commit_fault(conn, SLIME_DB_OP_SCHEMA_VERSION);
    if (rc == SLIME_DB_OK) {
        rc = query_u64_pragma(conn, "PRAGMA schema_version;", out_version);
    }
    emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_SCHEMA_VERSION, conn->active_tx_h, 0ULL,
               rc, conn->last_sqlite_ext_err, 0u, false, rc == SLIME_DB_OK ? *out_version : 0ULL, 0ULL, 0ULL,
               "schema_version", NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return rc;
}

int slime_store_v1_user_version(slime_store_handle_t conn_h, uint64_t *out_version) {
    if (!out_version) return SLIME_DB_ERR_RANGE;
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    rc = query_u64_pragma(conn, "PRAGMA user_version;", out_version);
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return rc;
}

int slime_store_v1_set_expected_schema_version(slime_store_handle_t conn_h, bool enabled, uint64_t expected) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    conn->expect_schema_ver = enabled;
    conn->expected_schema_ver = expected;
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_active_stmts(slime_store_handle_t conn_h, uint32_t *out_count) {
    if (!out_count) return SLIME_DB_ERR_RANGE;
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    *out_count = conn->active_stmts;
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_active_tx(slime_store_handle_t conn_h, slime_store_handle_t *out_tx) {
    if (!out_tx) return SLIME_DB_ERR_RANGE;
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    *out_tx = conn->active_tx_h;
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_last_error(
    slime_store_handle_t conn_h,
    int *out_db_err,
    int *out_sqlite_ext_err,
    char *out_msg,
    size_t msg_cap
) {
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    if (out_db_err) *out_db_err = conn->last_db_err;
    if (out_sqlite_ext_err) *out_sqlite_ext_err = conn->last_sqlite_ext_err;
    if (out_msg && msg_cap > 0u) {
        size_t n = strlen(conn->last_err_msg);
        if (n >= msg_cap) n = msg_cap - 1u;
        memcpy(out_msg, conn->last_err_msg, n);
        out_msg[n] = '\0';
    }
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

#ifdef SLIME_STORE_RECORDING
static int exec_sql_recorded_locked(v1_conn_t *conn, const char *sql, uint64_t *out_changes) {
    const char *cursor = sql;
    uint64_t total_changes = 0ULL;
    while (cursor && !sql_tail_is_empty(cursor)) {
        v1_stmt_t tmp;
        memset(&tmp, 0, sizeof(tmp));
        conn->preparing_stmt = &tmp;
        const char *tail = NULL;
        int prc = sqlite3_prepare_v2(conn->raw, cursor, -1, &tmp.raw, &tail);
        conn->preparing_stmt = NULL;
        if (prc != SQLITE_OK) {
            int mapped = record_sqlite_err(conn, prc);
            if (conn->active_tx) {
                conn->active_tx->prestate_incomplete = true;
                emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_EXEC, conn->active_tx_h, 0ULL,
                           mapped, conn->last_sqlite_ext_err, 0u, true, conn->active_tx->schema_version,
                           0ULL, 0ULL, "exec_sql_prepare_failed", NULL, 0u);
            }
            str_list_free(&tmp.touched_tables);
            return mapped;
        }
        if (!tmp.raw) {
            str_list_free(&tmp.touched_tables);
            break;
        }
        if (conn->active_tx) {
            if (tmp.saw_ddl) {
                conn->active_tx->reconcile = true;
                conn->active_tx->prestate_incomplete = true;
                emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_EXEC, conn->active_tx_h, 0ULL,
                           SLIME_DB_OK, SQLITE_OK, 0u, true, conn->active_tx->schema_version,
                           0ULL, 0ULL, "exec_sql_ddl_in_tx", NULL, 0u);
            } else {
                capture_stmt_prestate(conn, &tmp);
            }
        } else if (tmp.saw_pragma_write) {
            conn->queries.user_observed = false;
        }
        if (conn->active_tx && tmp.saw_pragma_write) {
            conn->active_tx->saw_pragma_write = true;
        }
        bool is_ro = sqlite3_stmt_readonly(tmp.raw) != 0;
        sqlite3_int64 before = changes_before_statement(conn);
        int src;
        do {
            src = sqlite3_step(tmp.raw);
        } while (src == SQLITE_ROW);
        check_unmanaged_write(conn, &tmp, before, src);
        int frc = sqlite3_finalize(tmp.raw);
        tmp.raw = NULL;
        str_list_free(&tmp.touched_tables);
        if (src != SQLITE_DONE) {
            if (conn->active_tx) conn->active_tx->reconcile = true;
            return record_sqlite_err(conn, src);
        }
        if (frc != SQLITE_OK) {
            return record_sqlite_err(conn, frc);
        }
        if (!is_ro) {
            total_changes += (uint64_t)sqlite3_changes64(conn->raw);
        }
        cursor = tail;
    }
    if (out_changes) *out_changes = total_changes;
    return SLIME_DB_OK;
}
#endif

int slime_store_v1_exec_sql(
    slime_store_handle_t conn_h,
    const char *sql,
    uint64_t deadline_ns,
    uint64_t *out_changes
) {
    if (!sql || sql[0] == '\0') return SLIME_DB_ERR_INVALID_SQL;
    if (out_changes) *out_changes = 0ULL;
    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;
    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    arm_op_deadline(conn, deadline_ns);
    rc = check_cancel_or_deadline(conn);
    if (rc == SLIME_DB_OK) rc = apply_non_commit_fault(conn, SLIME_DB_OP_EXEC);
    uint64_t changes = 0ULL;
    if (rc == SLIME_DB_OK) {
#ifdef SLIME_STORE_RECORDING
        if (conn->recorder_cb) {
            rc = exec_sql_recorded_locked(conn, sql, &changes);
        } else {
            rc = exec_pragma_checked(conn, sql);
            if (rc == SLIME_DB_OK) changes = (uint64_t)sqlite3_changes64(conn->raw);
        }
        emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_EXEC, conn->active_tx_h, 0ULL,
                   rc, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, changes, sql, NULL, 0u);
#else
        rc = exec_pragma_checked(conn, sql);
        if (rc == SLIME_DB_OK) changes = (uint64_t)sqlite3_changes64(conn->raw);
#endif
        if (rc == SLIME_DB_OK && out_changes) *out_changes = changes;
    }
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return rc;
}

int slime_store_v1_prepare(slime_store_handle_t conn_h, const char *sql, slime_store_handle_t *out_stmt) {
    if (!sql || sql[0] == '\0' || !out_stmt) return SLIME_DB_ERR_INVALID_SQL;
    *out_stmt = SLIME_STORE_HANDLE_INVALID;

    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;

    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    arm_op_deadline(conn, 0ULL);
    rc = check_cancel_or_deadline(conn);
    if (rc == SLIME_DB_OK) rc = apply_non_commit_fault(conn, SLIME_DB_OP_PREPARE);
    if (rc != SLIME_DB_OK) {
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return rc;
    }

    v1_stmt_t *stmt = (v1_stmt_t *)slime_store_calloc(1, sizeof(*stmt));
    if (!stmt) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "out of memory");
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return SLIME_DB_ERR_OTHER;
    }
    stmt->conn_h = conn_h;
    stmt->tx_h = conn->active_tx_h;
#ifdef SLIME_STORE_RECORDING
    /* The authorizer only observes tables at prepare time. A statement
     * prepared before recording can outlive attachment of the recorder. */
    stmt->tables_incomplete = !conn->recorder_cb;
    conn->preparing_stmt = stmt;
#endif
    const char *tail = NULL;
    int prc = sqlite3_prepare_v2(conn->raw, sql, -1, &stmt->raw, &tail);
#ifdef SLIME_STORE_RECORDING
    conn->preparing_stmt = NULL;
#endif
    if (prc != SQLITE_OK) {
        int mapped = record_sqlite_err(conn, prc);
#ifdef SLIME_STORE_RECORDING
        str_list_free(&stmt->touched_tables);
#endif
        free(stmt);
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return mapped;
    }
    if (!stmt->raw || !sql_tail_is_empty(tail)) {
        bool was_empty = (stmt->raw == NULL);
        if (stmt->raw) sqlite3_finalize(stmt->raw);
#ifdef SLIME_STORE_RECORDING
        str_list_free(&stmt->touched_tables);
#endif
        free(stmt);
        set_conn_err(conn, SLIME_DB_ERR_INVALID_SQL, SQLITE_ERROR,
                     was_empty ? "empty SQL statement" : "multiple SQL statements not allowed in prepare");
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return SLIME_DB_ERR_INVALID_SQL;
    }

    rc = handle_alloc(HK_STMT, stmt, &stmt->self_h);
    if (rc != SLIME_DB_OK) {
        sqlite3_finalize(stmt->raw);
#ifdef SLIME_STORE_RECORDING
        str_list_free(&stmt->touched_tables);
#endif
        free(stmt);
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return rc;
    }
    stmt_list_add(conn, stmt);
    *out_stmt = stmt->self_h;
    emit_event(conn, SLIME_STORE_EV_HANDLE_OPEN, SLIME_DB_OP_PREPARE, stmt->tx_h, stmt->self_h,
               SLIME_DB_OK, SQLITE_OK, 0u, false, 0ULL, 0ULL, 0ULL, sql, NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    handle_release(conn_h);
    return SLIME_DB_OK;
}

static void handle_release_locked(slime_store_handle_t h) {
    uint32_t slot = handle_slot(h);
    if (slot > 0u && slot < g_slot_cap && g_slots[slot].in_flight > 0u) {
        g_slots[slot].in_flight -= 1u;
        if (g_slots[slot].closing && g_slots[slot].in_flight == 0u) {
            pthread_cond_broadcast(&g_handles_cond);
        }
    }
}

static int acquire_stmt_and_conn(
    slime_store_handle_t stmt_h,
    v1_stmt_t **out_stmt,
    slime_store_handle_t *out_conn_h,
    v1_conn_t **out_conn
) {
    uint32_t sslot = handle_slot(stmt_h);
    uint32_t sgen = handle_gen(stmt_h);
    if (stmt_h == SLIME_STORE_HANDLE_INVALID || sslot == 0u || sgen == 0u) {
        return stale_err_for_kind((uint8_t)HK_STMT);
    }
    pthread_mutex_lock(&g_handles_mu);
    if (sslot >= g_slot_cap) {
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind((uint8_t)HK_STMT);
    }
    handle_slot_t *se = &g_slots[sslot];
    if (se->kind != (uint8_t)HK_STMT || se->gen != sgen || se->closing || !se->ptr) {
        uint8_t lk = se->kind != HK_NONE ? se->kind : se->last_kind;
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind(lk != HK_NONE ? lk : (uint8_t)HK_STMT);
    }
    v1_stmt_t *stmt = (v1_stmt_t *)se->ptr;
    slime_store_handle_t conn_h = stmt->conn_h;
    uint32_t cslot = handle_slot(conn_h);
    uint32_t cgen = handle_gen(conn_h);
    if (conn_h == SLIME_STORE_HANDLE_INVALID || cslot == 0u || cgen == 0u || cslot >= g_slot_cap) {
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind((uint8_t)HK_CONN);
    }
    handle_slot_t *ce = &g_slots[cslot];
    if (ce->kind != (uint8_t)HK_CONN || ce->gen != cgen || ce->closing || !ce->ptr) {
        uint8_t lk = ce->kind != HK_NONE ? ce->kind : ce->last_kind;
        pthread_mutex_unlock(&g_handles_mu);
        return stale_err_for_kind(lk != HK_NONE ? lk : (uint8_t)HK_CONN);
    }
    se->in_flight += 1u;
    ce->in_flight += 1u;
    v1_conn_t *conn = (v1_conn_t *)ce->ptr;
    pthread_mutex_unlock(&g_handles_mu);

    pthread_mutex_lock(&conn->mu);
    if (stmt->closed || !stmt->raw) {
        pthread_mutex_unlock(&conn->mu);
        pthread_mutex_lock(&g_handles_mu);
        handle_release_locked(conn_h);
        handle_release_locked(stmt_h);
        pthread_mutex_unlock(&g_handles_mu);
        return SLIME_DB_ERR_FINALIZED_HANDLE;
    }
    *out_stmt = stmt;
    *out_conn_h = conn_h;
    *out_conn = conn;
    return SLIME_DB_OK;
}

static void release_stmt_and_conn(slime_store_handle_t stmt_h, slime_store_handle_t conn_h, v1_conn_t *conn) {
    pthread_mutex_unlock(&conn->mu);
    pthread_mutex_lock(&g_handles_mu);
    handle_release_locked(conn_h);
    handle_release_locked(stmt_h);
    pthread_mutex_unlock(&g_handles_mu);
}

static int check_bind_index(v1_conn_t *conn, v1_stmt_t *stmt, int32_t idx) {
    int max = sqlite3_bind_parameter_count(stmt->raw);
    if (idx < 1 || idx > max) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_RANGE, "bind parameter index out of range");
        return SLIME_DB_ERR_RANGE;
    }
    return SLIME_DB_OK;
}

int slime_store_v1_bind_i64(slime_store_handle_t stmt_h, int32_t idx, int64_t val) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    rc = check_bind_index(conn, stmt, idx);
    if (rc == SLIME_DB_OK) {
        int brc = sqlite3_bind_int64(stmt->raw, (int)idx, (sqlite3_int64)val);
        rc = brc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, brc);
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_bind_f64(slime_store_handle_t stmt_h, int32_t idx, double val) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    if (isnan(val)) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_MISMATCH, "NaN float cannot be bound (SQLite coerces NaN to NULL)");
        rc = SLIME_DB_ERR_RANGE;
    } else {
        rc = check_bind_index(conn, stmt, idx);
        if (rc == SLIME_DB_OK) {
            int brc = sqlite3_bind_double(stmt->raw, (int)idx, val);
            rc = brc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, brc);
        }
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_bind_text(slime_store_handle_t stmt_h, int32_t idx, const char *text, size_t len) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    if ((!text && len > 0u) || len > (size_t)INT_MAX) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_TOOBIG, "text bind length invalid or exceeds INT_MAX");
        rc = SLIME_DB_ERR_RANGE;
    } else if (len > 0u && !valid_utf8((const uint8_t *)text, len)) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_MISMATCH, "text bind is not valid UTF-8");
        rc = SLIME_DB_ERR_RANGE;
    } else {
        rc = check_bind_index(conn, stmt, idx);
        if (rc == SLIME_DB_OK) {
            int brc = sqlite3_bind_text(stmt->raw, (int)idx, text ? text : "", (int)len, SQLITE_TRANSIENT);
            rc = brc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, brc);
        }
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_bind_blob(slime_store_handle_t stmt_h, int32_t idx, const uint8_t *data, size_t len) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    if ((!data && len > 0u) || len > (size_t)INT_MAX) {
        set_conn_err(conn, SLIME_DB_ERR_RANGE, SQLITE_TOOBIG, "blob bind length invalid or exceeds INT_MAX");
        rc = SLIME_DB_ERR_RANGE;
    } else {
        rc = check_bind_index(conn, stmt, idx);
        if (rc == SLIME_DB_OK) {
            int brc = sqlite3_bind_blob(stmt->raw, (int)idx, data ? data : (const uint8_t *)"", (int)len, SQLITE_TRANSIENT);
            rc = brc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, brc);
        }
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_bind_null(slime_store_handle_t stmt_h, int32_t idx) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    rc = check_bind_index(conn, stmt, idx);
    if (rc == SLIME_DB_OK) {
        int brc = sqlite3_bind_null(stmt->raw, (int)idx);
        rc = brc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, brc);
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_reset(slime_store_handle_t stmt_h) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    int rrc = sqlite3_reset(stmt->raw);
    rc = rrc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, rrc);
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_clear_bindings(slime_store_handle_t stmt_h) {
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    clear_conn_err(conn);
    int rrc = sqlite3_clear_bindings(stmt->raw);
    rc = rrc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, rrc);
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_stmt_exec(slime_store_handle_t stmt_h, uint64_t deadline_ns, uint64_t *out_changes) {
    if (out_changes) *out_changes = 0ULL;
    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = 0ULL;
    int rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;

    clear_conn_err(conn);
    arm_op_deadline(conn, deadline_ns);
    rc = check_cancel_or_deadline(conn);
    if (rc == SLIME_DB_OK) rc = apply_non_commit_fault(conn, SLIME_DB_OP_EXEC);
    if (rc != SLIME_DB_OK) {
        release_stmt_and_conn(stmt_h, conn_h, conn);
        return rc;
    }

    capture_stmt_prestate(conn, stmt);
#ifdef SLIME_STORE_RECORDING
    sqlite3_int64 before = changes_before_statement(conn);
#endif

    int step_rc;
    do {
        step_rc = sqlite3_step(stmt->raw);
    } while (step_rc == SQLITE_ROW);

    uint64_t changes = 0ULL;
    if (step_rc == SQLITE_DONE) {
        changes = (uint64_t)sqlite3_changes64(conn->raw);
        int reset_rc = sqlite3_reset(stmt->raw);
        rc = reset_rc == SQLITE_OK ? SLIME_DB_OK : record_sqlite_err(conn, reset_rc);
    } else {
        rc = record_sqlite_err(conn, step_rc);
        sqlite3_reset(stmt->raw);
    }
#ifdef SLIME_STORE_RECORDING
    check_unmanaged_write(conn, stmt, before, step_rc);
    if (rc != SLIME_DB_OK && conn->active_tx) conn->active_tx->reconcile = true;
#endif
    if (rc == SLIME_DB_OK && out_changes) *out_changes = changes;
    emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_EXEC, conn->active_tx_h, stmt_h,
               rc, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, changes, "stmt_exec", NULL, 0u);
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

static bool query_inject_sqlite(v1_conn_t *conn) {
#ifdef SLIME_STORE_FAULT_INJECT
    if (test_fault_serial(&g_test_sqlite_serial, &g_test_sqlite_fail_at)) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "injected SQLite call failure");
        return true;
    }
#else
    (void)conn;
#endif
    return false;
}

static int query_sqlite_column_count(v1_conn_t *conn, sqlite3_stmt *raw, uint32_t *out_count) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    int count = sqlite3_column_count(raw);
    if (count < 0) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "invalid column count");
        return SLIME_DB_ERR_OTHER;
    }
    *out_count = (uint32_t)count;
    return SLIME_DB_OK;
}

static int query_sqlite_column_name(
    v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, const char **out_name
) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    const char *name = sqlite3_column_name(raw, (int)col);
    if (!name) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "column name unavailable");
        return SLIME_DB_ERR_OTHER;
    }
    *out_name = name;
    return SLIME_DB_OK;
}

static int query_sqlite_step(v1_conn_t *conn, sqlite3_stmt *raw, int *out_step) {
    if (query_inject_sqlite(conn)) {
        *out_step = SQLITE_NOMEM;
        return SLIME_DB_ERR_OTHER;
    }
    *out_step = sqlite3_step(raw);
    return SLIME_DB_OK;
}

static int query_sqlite_reset(v1_conn_t *conn, sqlite3_stmt *raw) {
#ifdef SLIME_STORE_FAULT_INJECT
    if (query_inject_sqlite(conn)) {
        (void)sqlite3_reset(raw);
        return SLIME_DB_ERR_OTHER;
    }
#endif
    int reset_rc = sqlite3_reset(raw);
    if (reset_rc != SQLITE_OK) return record_sqlite_err(conn, reset_rc);
    return SLIME_DB_OK;
}

static int query_sqlite_cell_type(v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, int *out_type) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    *out_type = sqlite3_column_type(raw, (int)col);
    return SLIME_DB_OK;
}

static int query_sqlite_cell_i64(v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, int64_t *out_val) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    *out_val = (int64_t)sqlite3_column_int64(raw, (int)col);
    return SLIME_DB_OK;
}

static int query_sqlite_cell_f64(v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, double *out_val) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    *out_val = sqlite3_column_double(raw, (int)col);
    return SLIME_DB_OK;
}

static int query_sqlite_cell_text(
    v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, const uint8_t **out_ptr
) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    const unsigned char *p = sqlite3_column_text(raw, (int)col);
    if (!p && sqlite3_errcode(conn->raw) == SQLITE_NOMEM) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "out of memory reading text column");
        return SLIME_DB_ERR_OTHER;
    }
    *out_ptr = (const uint8_t *)p;
    return SLIME_DB_OK;
}

static int query_sqlite_cell_blob(
    v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, const uint8_t **out_ptr
) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    const void *p = sqlite3_column_blob(raw, (int)col);
    if (!p && sqlite3_errcode(conn->raw) == SQLITE_NOMEM) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "out of memory reading blob column");
        return SLIME_DB_ERR_OTHER;
    }
    *out_ptr = (const uint8_t *)p;
    return SLIME_DB_OK;
}

static int query_sqlite_cell_bytes(
    v1_conn_t *conn, sqlite3_stmt *raw, uint32_t col, size_t *out_len
) {
    if (query_inject_sqlite(conn)) return SLIME_DB_ERR_OTHER;
    int bytes = sqlite3_column_bytes(raw, (int)col);
    if (bytes < 0) {
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "invalid column byte count");
        return SLIME_DB_ERR_OTHER;
    }
    *out_len = (size_t)bytes;
    return SLIME_DB_OK;
}

int slime_store_v1_query_owned(slime_store_handle_t stmt_h, uint64_t deadline_ns, slime_store_handle_t *out_rows) {
    if (!out_rows) return SLIME_DB_ERR_RANGE;
    *out_rows = SLIME_STORE_HANDLE_INVALID;

    v1_stmt_t *stmt = NULL;
    v1_conn_t *conn = NULL;
    slime_store_handle_t conn_h = SLIME_STORE_HANDLE_INVALID;
    v1_rows_t *res = NULL;
    v1_col_meta_t *meta = NULL;
    bool meta_owned = false;
    owned_cell_t *row = NULL;
    bool row_inline = false;
    slime_store_handle_t rows_h = SLIME_STORE_HANDLE_INVALID;
    uint32_t col_count = 0u;
    uint32_t row_count = 0u;
    int step_rc = SQLITE_OK;
    int rc = SLIME_DB_OK;
    bool emit_query_error = false;
#ifdef SLIME_STORE_RECORDING
    sqlite3_int64 before = -1;
#endif

    rc = acquire_stmt_and_conn(stmt_h, &stmt, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;

    clear_conn_err(conn);
    arm_op_deadline(conn, deadline_ns);
    rc = check_cancel_or_deadline(conn);
    if (rc == SLIME_DB_OK) rc = apply_non_commit_fault(conn, SLIME_DB_OP_QUERY);
    if (rc != SLIME_DB_OK) goto cleanup;

    capture_stmt_prestate(conn, stmt);
#ifdef SLIME_STORE_RECORDING
    before = changes_before_statement(conn);
#endif

    rc = query_sqlite_column_count(conn, stmt->raw, &col_count);
    if (rc != SLIME_DB_OK) goto cleanup;

    res = (v1_rows_t *)slime_store_calloc(1u, sizeof(*res));
    if (!res) {
        rc = SLIME_DB_ERR_OTHER;
        set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
        goto cleanup;
    }
    res->col_count = col_count;
    res->row_count = 0u;
    res->row_cap = 0u;
    res->total_bytes = 0u;
    row_cells_init(res->inline_cells, SLIME_ROWS_INLINE_COLS);

    if (col_count > 0u) {
        meta = stmt->col_meta;
        bool match = meta && meta->col_count == col_count;
        if (match) {
            for (uint32_t c = 0u; c < col_count; ++c) {
                const char *name = NULL;
                rc = query_sqlite_column_name(conn, stmt->raw, c, &name);
                if (rc != SLIME_DB_OK) goto cleanup;
                size_t n = strlen(name);
                if (n != meta->lens[c] || (n > 0u && memcmp(name, meta->names[c], n) != 0)) {
                    match = false;
                    break;
                }
            }
        }
        if (!match) {
            meta = (v1_col_meta_t *)slime_store_calloc(1u, sizeof(*meta));
            if (!meta) {
                rc = SLIME_DB_ERR_OTHER;
                set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                goto cleanup;
            }
            meta_owned = true;
            atomic_init(&meta->refs, 1u);
            meta->col_count = col_count;
            meta->names = (char **)slime_store_calloc(col_count, sizeof(char *));
            meta->lens = (size_t *)slime_store_calloc(col_count, sizeof(size_t));
            if (!meta->names || !meta->lens) {
                rc = SLIME_DB_ERR_OTHER;
                set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                goto cleanup;
            }
            for (uint32_t c = 0u; c < col_count; ++c) {
                const char *name = NULL;
                rc = query_sqlite_column_name(conn, stmt->raw, c, &name);
                if (rc != SLIME_DB_OK) goto cleanup;
                size_t n = strlen(name);
                meta->names[c] = (char *)slime_store_malloc(n + 1u);
                if (!meta->names[c]) {
                    rc = SLIME_DB_ERR_OTHER;
                    set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                    goto cleanup;
                }
                if (n > 0u) memcpy(meta->names[c], name, n);
                meta->names[c][n] = '\0';
                meta->lens[c] = n;
            }
            col_meta_release(stmt->col_meta);
            stmt->col_meta = meta;
            meta_owned = false;
        }
        atomic_fetch_add_explicit(&meta->refs, 1u, memory_order_relaxed);
        res->col_meta = meta;
        for (uint32_t c = 0u; c < col_count; ++c) {
            res->total_bytes += meta->lens[c];
        }
        meta = NULL;
    }

    while (true) {
        rc = query_sqlite_step(conn, stmt->raw, &step_rc);
        if (rc != SLIME_DB_OK) break;
        if (step_rc != SQLITE_ROW) break;
        if (row_count >= SLIME_MAX_RESULT_ROWS) {
            rc = SLIME_DB_ERR_RANGE;
            set_conn_err(conn, rc, SQLITE_TOOBIG, "result row count exceeded limit");
            break;
        }

        row_inline = (row_count == 0u && col_count <= SLIME_ROWS_INLINE_COLS);
        if (row_inline) {
            row = col_count > 0u ? res->inline_cells : NULL;
            row_cells_init(row, col_count);
        } else {
            if (row_count == res->row_cap) {
                uint32_t next_cap = res->row_cap <= 1u ? 16u : res->row_cap * 2u;
                owned_cell_t **grown = NULL;
                if (res->rows == res->inline_rows) {
                    grown = (owned_cell_t **)slime_store_malloc((size_t)next_cap * sizeof(owned_cell_t *));
                    if (grown) grown[0] = res->inline_rows[0];
                } else {
                    grown = (owned_cell_t **)slime_store_realloc(res->rows, (size_t)next_cap * sizeof(owned_cell_t *));
                }
                if (!grown) {
                    rc = SLIME_DB_ERR_OTHER;
                    set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                    break;
                }
                res->rows = grown;
                res->row_cap = next_cap;
            }
            row = NULL;
            if (col_count > 0u) {
                row = (owned_cell_t *)slime_store_malloc((size_t)col_count * sizeof(*row));
                if (!row) {
                    rc = SLIME_DB_ERR_OTHER;
                    set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                    break;
                }
                row_cells_init(row, col_count);
            }
        }

        for (uint32_t c = 0u; c < col_count; ++c) {
            int ct = SQLITE_NULL;
            rc = query_sqlite_cell_type(conn, stmt->raw, c, &ct);
            if (rc != SLIME_DB_OK) break;
            if (ct == SQLITE_NULL) {
                row[c].type = (uint8_t)SLIME_DB_VAL_NULL;
            } else if (ct == SQLITE_INTEGER) {
                int64_t v = 0;
                rc = query_sqlite_cell_i64(conn, stmt->raw, c, &v);
                if (rc != SLIME_DB_OK) break;
                row[c].type = (uint8_t)SLIME_DB_VAL_I64;
                row[c].v.i64 = v;
            } else if (ct == SQLITE_FLOAT) {
                double v = 0.0;
                rc = query_sqlite_cell_f64(conn, stmt->raw, c, &v);
                if (rc != SLIME_DB_OK) break;
                row[c].type = (uint8_t)SLIME_DB_VAL_F64;
                row[c].v.f64 = v;
            } else if (ct == SQLITE_TEXT || ct == SQLITE_BLOB) {
                const uint8_t *src = NULL;
                if (ct == SQLITE_TEXT) {
                    rc = query_sqlite_cell_text(conn, stmt->raw, c, &src);
                } else {
                    rc = query_sqlite_cell_blob(conn, stmt->raw, c, &src);
                }
                if (rc != SLIME_DB_OK) break;
                size_t len = 0u;
                rc = query_sqlite_cell_bytes(conn, stmt->raw, c, &len);
                if (rc != SLIME_DB_OK) break;
                if (!src && len > 0u) {
                    rc = SLIME_DB_ERR_OTHER;
                    set_conn_err(conn, rc, SQLITE_NOMEM, "sqlite column value unavailable");
                    break;
                }
                if (len > SLIME_MAX_RESULT_BYTES || len > SLIME_MAX_RESULT_BYTES - res->total_bytes) {
                    rc = SLIME_DB_ERR_RANGE;
                    set_conn_err(conn, rc, SQLITE_TOOBIG, "result byte limit exceeded");
                    break;
                }
                uint8_t *copy = (uint8_t *)slime_store_malloc(len + 1u);
                if (!copy) {
                    rc = SLIME_DB_ERR_OTHER;
                    set_conn_err(conn, rc, SQLITE_NOMEM, "out of memory");
                    break;
                }
                /* Record ownership in the cell before any further work. */
                row[c].type = ct == SQLITE_TEXT
                    ? (uint8_t)SLIME_DB_VAL_TEXT : (uint8_t)SLIME_DB_VAL_BLOB;
                row[c].v.bytes.ptr = copy;
                row[c].v.bytes.len = len;
                if (len > 0u) memcpy(copy, src, len);
                copy[len] = 0u;
                res->total_bytes += len;
            } else {
                row[c].type = (uint8_t)SLIME_DB_VAL_NULL;
            }
        }
        if (rc != SLIME_DB_OK) break;

        /* Check every exit before publishing the fully built row. */
        if (row_inline) {
            res->rows = res->inline_rows;
            res->row_cap = 1u;
            res->inline_rows[0] = row;
        } else {
            res->rows[row_count] = row;
        }
        row_count += 1u;
        res->row_count = row_count;
        row = NULL;
        row_inline = false;
    }

    int reset_rc = query_sqlite_reset(conn, stmt->raw);
    if (rc == SLIME_DB_OK) {
        if (step_rc != SQLITE_DONE) {
            rc = record_sqlite_err(conn, step_rc);
        } else if (reset_rc != SLIME_DB_OK) {
            rc = reset_rc;
        }
    }
#ifdef SLIME_STORE_RECORDING
    check_unmanaged_write(conn, stmt, before, step_rc);
    if (rc != SLIME_DB_OK && conn->active_tx) conn->active_tx->reconcile = true;
#endif
    if (rc != SLIME_DB_OK) {
        emit_query_error = true;
        goto cleanup;
    }

    rows_h = SLIME_STORE_HANDLE_INVALID;
    int alloc_rc = handle_alloc(HK_ROWS, res, &rows_h);
    if (alloc_rc != SLIME_DB_OK) {
        rc = alloc_rc;
        set_conn_err(conn, rc, SQLITE_NOMEM, "failed to allocate result handle");
        goto cleanup;
    }
    *out_rows = rows_h;
    res = NULL; /* the handle now owns the rows and every cell buffer */
    emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_QUERY, conn->active_tx_h, stmt_h,
               SLIME_DB_OK, SQLITE_OK, 0u, false, 0ULL, 0ULL, row_count, "query_ok", NULL, 0u);
    rc = SLIME_DB_OK;
    goto cleanup;

cleanup:
    if (meta_owned) col_meta_release(meta);
    if (row) row_destroy(row, col_count, row_inline);
    if (res) rows_free_inner(res);
    if (emit_query_error) {
        emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_QUERY, conn->active_tx_h, stmt_h,
                   rc, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, 0ULL, "query_err", NULL, 0u);
    }
    release_stmt_and_conn(stmt_h, conn_h, conn);
    return rc;
}

int slime_store_v1_finalize(slime_store_handle_t stmt_h) {
    void *sp = NULL;
    slime_store_handle_t conn_h = SLIME_STORE_HANDLE_INVALID;
    v1_conn_t *conn = NULL;
    int rc = handle_begin_close_child(stmt_h, HK_STMT, &sp, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    v1_stmt_t *stmt = (v1_stmt_t *)sp;
    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    int frc = finalize_stmt_inner(conn, stmt);
    int inj = apply_non_commit_fault(conn, SLIME_DB_OP_FINALIZE);
    if (frc == SLIME_DB_OK && inj != SLIME_DB_OK) frc = inj;
    emit_event(conn, SLIME_STORE_EV_HANDLE_CLOSE, SLIME_DB_OP_FINALIZE, stmt->tx_h, stmt_h,
               frc, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, 0ULL, "stmt", NULL, 0u);
    pthread_mutex_unlock(&conn->mu);
    handle_finish_close(stmt_h);
    free(stmt);
    handle_release(conn_h);
    return frc;
}

static int acquire_rows(slime_store_handle_t h, v1_rows_t **out_r) {
    void *p = NULL;
    int rc = handle_acquire(h, HK_ROWS, &p);
    if (rc != SLIME_DB_OK) return rc;
    *out_r = (v1_rows_t *)p;
    return SLIME_DB_OK;
}

int slime_store_v1_rows_col_count(slime_store_handle_t rows_h, uint32_t *out_cols) {
    if (!out_cols) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    *out_cols = r->col_count;
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_row_count(slime_store_handle_t rows_h, uint32_t *out_rows) {
    if (!out_rows) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    *out_rows = r->row_count;
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_col_name(slime_store_handle_t rows_h, uint32_t col, const char **out_name, size_t *out_len) {
    if (!out_name) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    if (col >= r->col_count) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    *out_name = r->col_meta->names[col];
    if (out_len) *out_len = r->col_meta->lens[col];
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_cell_type(slime_store_handle_t rows_h, uint32_t row, uint32_t col, uint8_t *out_type) {
    if (!out_type) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    if (row >= r->row_count || col >= r->col_count) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    *out_type = r->rows[row][col].type;
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_cell_i64(slime_store_handle_t rows_h, uint32_t row, uint32_t col, int64_t *out_val) {
    if (!out_val) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    if (row >= r->row_count || col >= r->col_count || r->rows[row][col].type != SLIME_DB_VAL_I64) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    *out_val = r->rows[row][col].v.i64;
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_cell_f64(slime_store_handle_t rows_h, uint32_t row, uint32_t col, double *out_val) {
    if (!out_val) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    if (row >= r->row_count || col >= r->col_count || r->rows[row][col].type != SLIME_DB_VAL_F64) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    *out_val = r->rows[row][col].v.f64;
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_cell_bytes(
    slime_store_handle_t rows_h,
    uint32_t row,
    uint32_t col,
    const uint8_t **out_ptr,
    size_t *out_len
) {
    if (!out_ptr || !out_len) return SLIME_DB_ERR_RANGE;
    v1_rows_t *r = NULL;
    int rc = acquire_rows(rows_h, &r);
    if (rc != SLIME_DB_OK) return rc;
    if (row >= r->row_count || col >= r->col_count) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    uint8_t t = r->rows[row][col].type;
    if (t != SLIME_DB_VAL_TEXT && t != SLIME_DB_VAL_BLOB) {
        handle_release(rows_h);
        return SLIME_DB_ERR_RANGE;
    }
    *out_ptr = r->rows[row][col].v.bytes.ptr;
    *out_len = r->rows[row][col].v.bytes.len;
    handle_release(rows_h);
    return SLIME_DB_OK;
}

int slime_store_v1_rows_free(slime_store_handle_t rows_h) {
    void *p = NULL;
    int rc = handle_begin_close(rows_h, HK_ROWS, &p);
    if (rc != SLIME_DB_OK) return rc;
    handle_finish_close(rows_h);
    rows_free_inner((v1_rows_t *)p);
    return SLIME_DB_OK;
}

/* Finalizes any statements attached to `tx_h` while `conn->mu` is held. */
static int finalize_tx_stmts_locked(v1_conn_t *conn, slime_store_handle_t tx_h) {
    int first_err = SLIME_DB_OK;
    while (true) {
        v1_stmt_t *victim = NULL;
        for (v1_stmt_t *s = conn->stmts_head; s; s = s->next) {
            if (s->tx_h == tx_h) {
                victim = s;
                break;
            }
        }
        if (!victim) break;
        slime_store_handle_t sh = victim->self_h;
        pthread_mutex_unlock(&conn->mu);
        void *sp = NULL;
        int brc = handle_begin_close(sh, HK_STMT, &sp);
        pthread_mutex_lock(&conn->mu);
        if (brc == SLIME_DB_OK) {
            int frc = cleanup_stmt_locked(conn, (v1_stmt_t *)sp);
            if (frc != SLIME_DB_OK && first_err == SLIME_DB_OK) first_err = frc;
            handle_finish_close(sh);
            free(sp);
        } else {
            break;
        }
    }
    return first_err;
}

static bool has_tx_stmts_locked(const v1_conn_t *conn, slime_store_handle_t tx_h) {
    for (v1_stmt_t *s = conn->stmts_head; s; s = s->next) {
        if (s->tx_h == tx_h) return true;
    }
    return false;
}

int slime_store_v1_begin_immediate(slime_store_handle_t conn_h, uint64_t deadline_ns, slime_store_handle_t *out_tx) {
    if (!out_tx) return SLIME_DB_ERR_RANGE;
    *out_tx = SLIME_STORE_HANDLE_INVALID;

    void *p = NULL;
    int rc = handle_acquire(conn_h, HK_CONN, &p);
    if (rc != SLIME_DB_OK) return rc;
    v1_conn_t *conn = (v1_conn_t *)p;

    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    arm_op_deadline(conn, deadline_ns);
    if (conn->active_tx != NULL || !sqlite3_get_autocommit(conn->raw)) {
        set_conn_err(conn, SLIME_DB_ERR_LOCKED, SQLITE_LOCKED, "transaction already active on connection");
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return SLIME_DB_ERR_LOCKED;
    }
    pthread_mutex_unlock(&conn->mu);

    fire_barrier(conn, SLIME_STORE_HANDLE_INVALID, "before_begin");

    pthread_mutex_lock(&conn->mu);
    rc = check_cancel_or_deadline(conn);
    if (rc == SLIME_DB_OK) rc = apply_non_commit_fault(conn, SLIME_DB_OP_BEGIN_TX);
    if (rc == SLIME_DB_OK) rc = check_schema_expectation(conn);
    if (rc == SLIME_DB_OK) rc = exec_pragma_checked(conn, "BEGIN IMMEDIATE;");
    if (rc != SLIME_DB_OK) {
        emit_event(conn, SLIME_STORE_EV_CAP_CALL, SLIME_DB_OP_BEGIN_TX, 0ULL, 0ULL,
                   rc, conn->last_sqlite_ext_err, 0u, false, 0ULL, 0ULL, 0ULL, "begin_err", NULL, 0u);
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return rc;
    }

    uint64_t schema_ver = 0ULL;
    int schema_rc = SLIME_DB_OK;
#ifdef SLIME_STORE_RECORDING
    if (!conn->recorder_cb || !(conn->record_full && conn->record_full())) {
        schema_rc = query_u64_pragma(conn, "PRAGMA schema_version;", &schema_ver);
    }
#else
    schema_rc = query_u64_pragma(conn, "PRAGMA schema_version;", &schema_ver);
#endif

    v1_tx_t *tx = (v1_tx_t *)slime_store_calloc(1, sizeof(*tx));
    if (!tx) {
        exec_pragma_checked(conn, "ROLLBACK;");
        set_conn_err(conn, SLIME_DB_ERR_OTHER, SQLITE_NOMEM, "out of memory");
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return SLIME_DB_ERR_OTHER;
    }
    tx->conn_h = conn_h;
    tx->schema_version = schema_ver;
    rc = handle_alloc(HK_TX, tx, &tx->self_h);
    if (rc != SLIME_DB_OK) {
        exec_pragma_checked(conn, "ROLLBACK;");
        free(tx);
        set_conn_err(conn, rc, SQLITE_NOMEM, "failed to allocate transaction handle");
        pthread_mutex_unlock(&conn->mu);
        handle_release(conn_h);
        return rc;
    }
    conn->active_tx = tx;
    conn->active_tx_h = tx->self_h;
    slime_store_handle_t tx_h = tx->self_h;
    *out_tx = tx_h;
    emit_event(conn, SLIME_STORE_EV_HANDLE_OPEN, SLIME_DB_OP_BEGIN_TX, tx_h, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, schema_ver, 0ULL, 0ULL, "begin_immediate", NULL, 0u);
#ifdef SLIME_STORE_RECORDING
    tx->intent_schema = schema_ver;
    if (conn->queries.delta_enabled && !conn->record_full()) begin_delta(conn, tx);
    if (schema_rc == SLIME_DB_OK && conn->recorder_cb && conn->queries.delta_enabled &&
        !(conn->record_full && conn->record_full()) &&
        !version_deny_armed(conn) && conn->queries.user_observed && !conn->queries.stale) {
        tx->user_version = conn->queries.user_version;
        tx->versions_valid = true;
    }
    if (schema_rc != SLIME_DB_OK && conn->recorder_cb) {
        emit_event(conn, SLIME_STORE_EV_RECORD_GAP, SLIME_DB_OP_BEGIN_TX, tx_h, 0ULL,
                   schema_rc, conn->last_sqlite_ext_err, 0u, true, 0ULL, 0ULL, 0ULL,
                   "begin_schema_version_unavailable", NULL, 0u);
        clear_conn_err(conn);
    }
#else
    (void)schema_rc;
#endif
    pthread_mutex_unlock(&conn->mu);

    fire_barrier(conn, tx_h, "after_begin");
    handle_release(conn_h);
    return SLIME_DB_OK;
}

int slime_store_v1_commit(slime_store_handle_t tx_h) {
    void *tp = NULL;
    slime_store_handle_t conn_h = SLIME_STORE_HANDLE_INVALID;
    v1_conn_t *conn = NULL;
    int rc = handle_begin_close_child(tx_h, HK_TX, &tp, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    v1_tx_t *tx = (v1_tx_t *)tp;

    fire_barrier(conn, tx_h, "before_commit");

    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    arm_op_deadline(conn, 0ULL);

    /* Cancellation or expired deadline before COMMIT triggers guaranteed rollback. */
    int pre_rc = check_cancel_or_deadline(conn);
    if (pre_rc != SLIME_DB_OK) {
        int fin_err = finalize_tx_stmts_locked(conn, tx_h);
        int rrc = sqlite3_get_autocommit(conn->raw) ? SLIME_DB_OK : exec_pragma_checked(conn, "ROLLBACK;");
#ifdef SLIME_STORE_RECORDING
        uint8_t outcome = rrc == SLIME_DB_OK ? (uint8_t)SLIME_DB_OUTCOME_ROLLED_BACK : (uint8_t)SLIME_DB_OUTCOME_UNCERTAIN;
        emit_tx_end(conn, tx, SLIME_DB_OP_COMMIT, pre_rc, conn->last_sqlite_ext_err,
                    outcome, 0, "aborted_before_commit");
#endif
        conn->active_tx = NULL;
        conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
        tx->closed = true;
#ifdef SLIME_STORE_RECORDING
        str_list_free(&tx->captured_tables);
#endif
        pthread_mutex_unlock(&conn->mu);
        handle_finish_close(tx_h);
        free(tx);
        handle_release(conn_h);
        if (rrc != SLIME_DB_OK) return SLIME_DB_ERR_COMMIT_UNCERTAIN;
        return fin_err != SLIME_DB_OK ? fin_err : pre_rc;
    }

    if (has_tx_stmts_locked(conn, tx_h)) {
        set_conn_err(conn, SLIME_DB_ERR_ACTIVE_STMTS, SQLITE_BUSY,
                     "cannot commit transaction with active statements");
        pthread_mutex_unlock(&conn->mu);
        handle_abort_close(tx_h);
        handle_release(conn_h);
        return SLIME_DB_ERR_ACTIVE_STMTS;
    }

#ifdef SLIME_STORE_RECORDING
    uint64_t changes = (uint64_t)sqlite3_changes64(conn->raw);
    byte_buf_t commit_snap = {0};
    capture_tx_commit_snapshot(conn, tx, &commit_snap);
    emit_event(conn, SLIME_STORE_EV_TX_COMMIT_INTENT, SLIME_DB_OP_COMMIT, tx_h, 0ULL,
               SLIME_DB_OK, SQLITE_OK, 0u, false, tx->schema_version, 0ULL, changes,
               "commit_intent", commit_snap.data, commit_snap.len);
    release_snapshot(conn, &commit_snap);
#endif

#ifdef SLIME_STORE_FAULT_INJECT
    slime_store_fault_kind_t f = SLIME_STORE_FAULT_NONE;
    if (take_fault(conn, SLIME_DB_OP_COMMIT, &f)) {
        if (f == SLIME_STORE_FAULT_COMMIT_UNCERTAIN_COMMITTED) {
            int crc = exec_pragma_checked(conn, "COMMIT;");
            (void)crc;
            set_conn_err(conn, SLIME_DB_ERR_COMMIT_UNCERTAIN, SQLITE_IOERR_FSYNC,
                         "injected ambiguous commit outcome (committed)");
            emit_tx_end(conn, tx, SLIME_DB_OP_COMMIT, SLIME_DB_ERR_COMMIT_UNCERTAIN,
                        SQLITE_IOERR_FSYNC, SLIME_DB_OUTCOME_UNCERTAIN, changes, "commit_uncertain");
            conn->active_tx = NULL;
            conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
            tx->closed = true;
#ifdef SLIME_STORE_RECORDING
            str_list_free(&tx->captured_tables);
#endif
            pthread_mutex_unlock(&conn->mu);
            handle_finish_close(tx_h);
            free(tx);
            handle_release(conn_h);
            return SLIME_DB_ERR_COMMIT_UNCERTAIN;
        }
        if (f == SLIME_STORE_FAULT_COMMIT_UNCERTAIN_ROLLED_BACK) {
            (void)exec_pragma_checked(conn, "ROLLBACK;");
            set_conn_err(conn, SLIME_DB_ERR_COMMIT_UNCERTAIN, SQLITE_IOERR_FSYNC,
                         "injected ambiguous commit outcome (rolled back)");
            emit_tx_end(conn, tx, SLIME_DB_OP_COMMIT, SLIME_DB_ERR_COMMIT_UNCERTAIN,
                        SQLITE_IOERR_FSYNC, SLIME_DB_OUTCOME_UNCERTAIN, changes, "commit_uncertain");
            conn->active_tx = NULL;
            conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
            tx->closed = true;
#ifdef SLIME_STORE_RECORDING
            str_list_free(&tx->captured_tables);
#endif
            pthread_mutex_unlock(&conn->mu);
            handle_finish_close(tx_h);
            free(tx);
            handle_release(conn_h);
            return SLIME_DB_ERR_COMMIT_UNCERTAIN;
        }
        /* Re-arm non-uncertain fault via direct mapping and roll back cleanly. */
        int ferr = SLIME_DB_ERR_OTHER;
        int fext = SQLITE_ERROR;
        if (f == SLIME_STORE_FAULT_BUSY) { ferr = SLIME_DB_ERR_BUSY; fext = SQLITE_BUSY; }
        else if (f == SLIME_STORE_FAULT_FULL) { ferr = SLIME_DB_ERR_NO_SPACE; fext = SQLITE_FULL; }
        else if (f == SLIME_STORE_FAULT_IOERR) { ferr = SLIME_DB_ERR_IO; fext = SQLITE_IOERR_FSYNC; }
        else if (f == SLIME_STORE_FAULT_SCHEMA_MISMATCH) { ferr = SLIME_DB_ERR_SCHEMA_MISMATCH; fext = SQLITE_SCHEMA; }
        int rrc = sqlite3_get_autocommit(conn->raw) ? SLIME_DB_OK : exec_pragma_checked(conn, "ROLLBACK;");
        if (rrc != SLIME_DB_OK) {
            ferr = SLIME_DB_ERR_COMMIT_UNCERTAIN;
            fext = conn->last_sqlite_ext_err;
        }
        set_conn_err(conn, ferr, fext, "injected commit failure");
        emit_tx_end(conn, tx, SLIME_DB_OP_COMMIT, ferr, fext,
                    rrc == SLIME_DB_OK ? SLIME_DB_OUTCOME_ROLLED_BACK : SLIME_DB_OUTCOME_UNCERTAIN,
                    changes, "commit_fault_rollback");
        conn->active_tx = NULL;
        conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
        tx->closed = true;
#ifdef SLIME_STORE_RECORDING
        str_list_free(&tx->captured_tables);
#endif
        pthread_mutex_unlock(&conn->mu);
        handle_finish_close(tx_h);
        free(tx);
        handle_release(conn_h);
        return ferr;
    }
#endif

    rc = exec_pragma_checked(conn, "COMMIT;");
    uint8_t outcome = SLIME_DB_OUTCOME_COMMITTED;
    if (rc != SLIME_DB_OK) {
        int saved_err = rc;
        int saved_ext = conn->last_sqlite_ext_err;
        if (sqlite3_get_autocommit(conn->raw)) {
            /* SQLite ended the transaction on error (e.g. IOERR/FULL): durability is ambiguous. */
            outcome = SLIME_DB_OUTCOME_UNCERTAIN;
            rc = SLIME_DB_ERR_COMMIT_UNCERTAIN;
        } else {
            int rrc = exec_pragma_checked(conn, "ROLLBACK;");
            if (rrc != SLIME_DB_OK) {
                outcome = SLIME_DB_OUTCOME_UNCERTAIN;
                rc = SLIME_DB_ERR_COMMIT_UNCERTAIN;
            } else {
                outcome = SLIME_DB_OUTCOME_ROLLED_BACK;
                rc = saved_err;
                conn->last_db_err = saved_err;
                conn->last_sqlite_ext_err = saved_ext;
            }
        }
    }

#ifdef SLIME_STORE_RECORDING
    /* Bootstrap CREATE TABLE and seeding can share a transaction. Such a
     * successful local schema change invalidates cached scans but is not
     * evidence of another writer. Keep the prior version after rollback. */
    if (outcome == SLIME_DB_OUTCOME_COMMITTED && tx->intent_schema != tx->schema_version) {
        conn->queries.schema_version = tx->intent_schema;
        conn->queries.stale = true;
    } else if (outcome != SLIME_DB_OUTCOME_COMMITTED) {
        conn->queries.user_observed = false;
    }
#endif
    emit_tx_end(conn, tx, SLIME_DB_OP_COMMIT, rc, conn->last_sqlite_ext_err, outcome, changes,
                outcome == SLIME_DB_OUTCOME_COMMITTED ? "committed" :
                (outcome == SLIME_DB_OUTCOME_ROLLED_BACK ? "rolled_back" : "uncertain"));

    conn->active_tx = NULL;
    conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
    tx->closed = true;
#ifdef SLIME_STORE_RECORDING
    str_list_free(&tx->captured_tables);
#endif
    pthread_mutex_unlock(&conn->mu);

    if (outcome == SLIME_DB_OUTCOME_COMMITTED) {
        fire_barrier(conn, tx_h, "after_commit");
    }
    handle_finish_close(tx_h);
    free(tx);
    handle_release(conn_h);
    return rc;
}

int slime_store_v1_rollback(slime_store_handle_t tx_h) {
    void *tp = NULL;
    slime_store_handle_t conn_h = SLIME_STORE_HANDLE_INVALID;
    v1_conn_t *conn = NULL;
    int rc = handle_begin_close_child(tx_h, HK_TX, &tp, &conn_h, &conn);
    if (rc != SLIME_DB_OK) return rc;
    v1_tx_t *tx = (v1_tx_t *)tp;
    pthread_mutex_lock(&conn->mu);
    clear_conn_err(conn);
    int fin_err = finalize_tx_stmts_locked(conn, tx_h);
    int rrc = sqlite3_get_autocommit(conn->raw) ? SLIME_DB_OK : exec_pragma_checked(conn, "ROLLBACK;");
#ifdef SLIME_STORE_RECORDING
    uint8_t outcome = rrc == SLIME_DB_OK ? (uint8_t)SLIME_DB_OUTCOME_ROLLED_BACK : (uint8_t)SLIME_DB_OUTCOME_UNCERTAIN;
    /* A clean rollback without DDL, pragma writes, or staleness cannot change
     * user_version; external writers still invalidate it via data_version. */
    if (outcome != SLIME_DB_OUTCOME_ROLLED_BACK || tx->reconcile || tx->saw_pragma_write || conn->queries.stale) {
        conn->queries.user_observed = false;
    }
    emit_tx_end(conn, tx, SLIME_DB_OP_ROLLBACK, rrc, conn->last_sqlite_ext_err,
                outcome, 0, "rollback");
#endif
    conn->active_tx = NULL;
    conn->active_tx_h = SLIME_STORE_HANDLE_INVALID;
    tx->closed = true;
#ifdef SLIME_STORE_RECORDING
    str_list_free(&tx->captured_tables);
#endif
    pthread_mutex_unlock(&conn->mu);
    handle_finish_close(tx_h);
    free(tx);
    handle_release(conn_h);
    return rrc != SLIME_DB_OK ? rrc : fin_err;
}

/* ============================================================================
 * Strict RFC 8259 canonical JSON serializer (duplicate key check + key sort)
 * ============================================================================ */

typedef struct {
    const char *src;
    size_t len;
    size_t pos;
    uint32_t depth;
} jparser_t;

typedef struct {
    char *key;
    size_t key_len;
    char *raw_canon;
    size_t raw_len;
} jmember_t;

static void jskip_ws(jparser_t *p) {
    while (p->pos < p->len) {
        char c = p->src[p->pos];
        if (c == ' ' || c == '\t' || c == '\r' || c == '\n') p->pos++;
        else break;
    }
}

static bool append_utf8_cp(byte_buf_t *out, uint32_t cp) {
    uint8_t b[4];
    if (cp <= 0x7fu) {
        b[0] = (uint8_t)cp;
        return buf_push(out, b, 1u);
    }
    if (cp <= 0x7ffu) {
        b[0] = (uint8_t)(0xc0u | (cp >> 6));
        b[1] = (uint8_t)(0x80u | (cp & 0x3fu));
        return buf_push(out, b, 2u);
    }
    if (cp <= 0xffffu) {
        b[0] = (uint8_t)(0xe0u | (cp >> 12));
        b[1] = (uint8_t)(0x80u | ((cp >> 6) & 0x3fu));
        b[2] = (uint8_t)(0x80u | (cp & 0x3fu));
        return buf_push(out, b, 3u);
    }
    if (cp <= 0x10ffffu) {
        b[0] = (uint8_t)(0xf0u | (cp >> 18));
        b[1] = (uint8_t)(0x80u | ((cp >> 12) & 0x3fu));
        b[2] = (uint8_t)(0x80u | ((cp >> 6) & 0x3fu));
        b[3] = (uint8_t)(0x80u | (cp & 0x3fu));
        return buf_push(out, b, 4u);
    }
    return false;
}

static int parse_hex4(jparser_t *p, uint32_t *out_val) {
    if (p->pos + 4u > p->len) return -1;
    uint32_t v = 0u;
    for (int i = 0; i < 4; ++i) {
        char c = p->src[p->pos++];
        v <<= 4;
        if (c >= '0' && c <= '9') v |= (uint32_t)(c - '0');
        else if (c >= 'a' && c <= 'f') v |= (uint32_t)(c - 'a' + 10);
        else if (c >= 'A' && c <= 'F') v |= (uint32_t)(c - 'A' + 10);
        else return -1;
    }
    *out_val = v;
    return 0;
}

static bool write_canon_str(byte_buf_t *out, const uint8_t *s, size_t len) {
    if (!buf_push_u8(out, '"')) return false;
    static const char hex[] = "0123456789abcdef";
    for (size_t i = 0u; i < len; ++i) {
        uint8_t c = s[i];
        if (c == '"') { if (!buf_push(out, "\\\"", 2u)) return false; }
        else if (c == '\\') { if (!buf_push(out, "\\\\", 2u)) return false; }
        else if (c == '\b') { if (!buf_push(out, "\\b", 2u)) return false; }
        else if (c == '\f') { if (!buf_push(out, "\\f", 2u)) return false; }
        else if (c == '\n') { if (!buf_push(out, "\\n", 2u)) return false; }
        else if (c == '\r') { if (!buf_push(out, "\\r", 2u)) return false; }
        else if (c == '\t') { if (!buf_push(out, "\\t", 2u)) return false; }
        else if (c < 0x20u) {
            char esc[6] = { '\\', 'u', '0', '0', hex[(c >> 4) & 0xf], hex[c & 0xf] };
            if (!buf_push(out, esc, 6u)) return false;
        } else {
            if (!buf_push_u8(out, c)) return false;
        }
    }
    return buf_push_u8(out, '"');
}

static int jparse_string_decoded(jparser_t *p, byte_buf_t *decoded) {
    if (p->pos >= p->len || p->src[p->pos] != '"') return SLIME_DB_ERR_INVALID_SQL;
    p->pos++;
    while (p->pos < p->len) {
        uint8_t c = (uint8_t)p->src[p->pos++];
        if (c == '"') return SLIME_DB_OK;
        if (c < 0x20u) return SLIME_DB_ERR_INVALID_SQL;
        if (c == '\\') {
            if (p->pos >= p->len) return SLIME_DB_ERR_INVALID_SQL;
            char e = p->src[p->pos++];
            uint8_t ch;
            if (e == '"' || e == '\\' || e == '/') ch = (uint8_t)e;
            else if (e == 'b') ch = '\b';
            else if (e == 'f') ch = '\f';
            else if (e == 'n') ch = '\n';
            else if (e == 'r') ch = '\r';
            else if (e == 't') ch = '\t';
            else if (e == 'u') {
                uint32_t hi = 0u;
                if (parse_hex4(p, &hi) != 0) return SLIME_DB_ERR_INVALID_SQL;
                if (hi >= 0xd800u && hi <= 0xdbffu) {
                    if (p->pos + 2u > p->len || p->src[p->pos] != '\\' || p->src[p->pos + 1u] != 'u') {
                        return SLIME_DB_ERR_INVALID_SQL;
                    }
                    p->pos += 2u;
                    uint32_t lo = 0u;
                    if (parse_hex4(p, &lo) != 0 || lo < 0xdc00u || lo > 0xdfffu) {
                        return SLIME_DB_ERR_INVALID_SQL;
                    }
                    hi = 0x10000u + (((hi - 0xd800u) << 10) | (lo - 0xdc00u));
                } else if (hi >= 0xdc00u && hi <= 0xdfffu) {
                    return SLIME_DB_ERR_INVALID_SQL;
                }
                if (!append_utf8_cp(decoded, hi)) return SLIME_DB_ERR_OTHER;
                continue;
            } else {
                return SLIME_DB_ERR_INVALID_SQL;
            }
            if (!buf_push_u8(decoded, ch)) return SLIME_DB_ERR_OTHER;
        } else {
            if (!buf_push_u8(decoded, c)) return SLIME_DB_ERR_OTHER;
        }
    }
    return SLIME_DB_ERR_INVALID_SQL;
}

static int jmember_cmp(const void *a, const void *b) {
    const jmember_t *ma = (const jmember_t *)a;
    const jmember_t *mb = (const jmember_t *)b;
    size_t n = ma->key_len < mb->key_len ? ma->key_len : mb->key_len;
    int c = n > 0u ? memcmp(ma->key, mb->key, n) : 0;
    if (c != 0) return c;
    if (ma->key_len < mb->key_len) return -1;
    if (ma->key_len > mb->key_len) return 1;
    return 0;
}

static int jparse_value(jparser_t *p, byte_buf_t *out) {
    jskip_ws(p);
    if (p->pos >= p->len) return SLIME_DB_ERR_INVALID_SQL;
    char c = p->src[p->pos];

    if (c == '"') {
        byte_buf_t dec = {0};
        int rc = jparse_string_decoded(p, &dec);
        if (rc == SLIME_DB_OK && !write_canon_str(out, dec.data, dec.len)) rc = SLIME_DB_ERR_OTHER;
        free(dec.data);
        return rc;
    }
    if (c == '{') {
        if (++p->depth > SLIME_JSON_MAX_DEPTH) return SLIME_DB_ERR_RANGE;
        p->pos++;
        jskip_ws(p);
        jmember_t *members = NULL;
        size_t count = 0u, cap = 0u;
        int rc = SLIME_DB_OK;
        if (p->pos < p->len && p->src[p->pos] == '}') {
            p->pos++;
        } else {
            while (true) {
                jskip_ws(p);
                byte_buf_t key = {0};
                rc = jparse_string_decoded(p, &key);
                if (rc != SLIME_DB_OK) { free(key.data); break; }
                jskip_ws(p);
                if (p->pos >= p->len || p->src[p->pos] != ':') {
                    free(key.data);
                    rc = SLIME_DB_ERR_INVALID_SQL;
                    break;
                }
                p->pos++;
                byte_buf_t val = {0};
                rc = jparse_value(p, &val);
                if (rc != SLIME_DB_OK) { free(key.data); free(val.data); break; }
                if (count == cap) {
                    size_t next = cap == 0u ? 8u : cap * 2u;
                    jmember_t *grown = (jmember_t *)slime_store_realloc(members, next * sizeof(jmember_t));
                    if (!grown) { free(key.data); free(val.data); rc = SLIME_DB_ERR_OTHER; break; }
                    members = grown;
                    cap = next;
                }
                members[count].key = (char *)key.data;
                members[count].key_len = key.len;
                members[count].raw_canon = (char *)val.data;
                members[count].raw_len = val.len;
                count++;
                jskip_ws(p);
                if (p->pos >= p->len) { rc = SLIME_DB_ERR_INVALID_SQL; break; }
                if (p->src[p->pos] == '}') { p->pos++; break; }
                if (p->src[p->pos] != ',') { rc = SLIME_DB_ERR_INVALID_SQL; break; }
                p->pos++;
            }
        }
        if (rc == SLIME_DB_OK && count > 1u) {
            qsort(members, count, sizeof(jmember_t), jmember_cmp);
            for (size_t i = 1u; i < count; ++i) {
                if (jmember_cmp(&members[i - 1u], &members[i]) == 0) {
                    rc = SLIME_DB_ERR_UNIQUE_CONFLICT;
                    break;
                }
            }
        }
        if (rc == SLIME_DB_OK) {
            bool ok = buf_push_u8(out, '{');
            for (size_t i = 0u; ok && i < count; ++i) {
                if (i > 0u) ok = buf_push_u8(out, ',');
                ok = ok && write_canon_str(out, (const uint8_t *)members[i].key, members[i].key_len);
                ok = ok && buf_push_u8(out, ':');
                ok = ok && buf_push(out, members[i].raw_canon, members[i].raw_len);
            }
            ok = ok && buf_push_u8(out, '}');
            if (!ok) rc = SLIME_DB_ERR_OTHER;
        }
        for (size_t i = 0u; i < count; ++i) {
            free(members[i].key);
            free(members[i].raw_canon);
        }
        free(members);
        p->depth--;
        return rc;
    }
    if (c == '[') {
        if (++p->depth > SLIME_JSON_MAX_DEPTH) return SLIME_DB_ERR_RANGE;
        p->pos++;
        jskip_ws(p);
        if (!buf_push_u8(out, '[')) return SLIME_DB_ERR_OTHER;
        if (p->pos < p->len && p->src[p->pos] == ']') {
            p->pos++;
            p->depth--;
            return buf_push_u8(out, ']') ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
        }
        size_t idx = 0u;
        while (true) {
            if (idx++ > 0u && !buf_push_u8(out, ',')) return SLIME_DB_ERR_OTHER;
            int rc = jparse_value(p, out);
            if (rc != SLIME_DB_OK) return rc;
            jskip_ws(p);
            if (p->pos >= p->len) return SLIME_DB_ERR_INVALID_SQL;
            if (p->src[p->pos] == ']') { p->pos++; break; }
            if (p->src[p->pos] != ',') return SLIME_DB_ERR_INVALID_SQL;
            p->pos++;
        }
        p->depth--;
        return buf_push_u8(out, ']') ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
    }
    if (c == 't' && p->pos + 4u <= p->len && memcmp(p->src + p->pos, "true", 4u) == 0) {
        p->pos += 4u;
        return buf_push(out, "true", 4u) ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
    }
    if (c == 'f' && p->pos + 5u <= p->len && memcmp(p->src + p->pos, "false", 5u) == 0) {
        p->pos += 5u;
        return buf_push(out, "false", 5u) ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
    }
    if (c == 'n' && p->pos + 4u <= p->len && memcmp(p->src + p->pos, "null", 4u) == 0) {
        p->pos += 4u;
        return buf_push(out, "null", 4u) ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
    }
    if (c == '-' || (c >= '0' && c <= '9')) {
        size_t start = p->pos;
        if (p->src[p->pos] == '-') p->pos++;
        if (p->pos >= p->len) return SLIME_DB_ERR_INVALID_SQL;
        if (p->src[p->pos] == '0') {
            p->pos++;
            if (p->pos < p->len && p->src[p->pos] >= '0' && p->src[p->pos] <= '9') {
                return SLIME_DB_ERR_INVALID_SQL; /* leading zero */
            }
        } else if (p->src[p->pos] >= '1' && p->src[p->pos] <= '9') {
            while (p->pos < p->len && p->src[p->pos] >= '0' && p->src[p->pos] <= '9') p->pos++;
        } else {
            return SLIME_DB_ERR_INVALID_SQL;
        }
        if (p->pos < p->len && p->src[p->pos] == '.') {
            p->pos++;
            if (p->pos >= p->len || p->src[p->pos] < '0' || p->src[p->pos] > '9') {
                return SLIME_DB_ERR_INVALID_SQL;
            }
            while (p->pos < p->len && p->src[p->pos] >= '0' && p->src[p->pos] <= '9') p->pos++;
        }
        if (p->pos < p->len && (p->src[p->pos] == 'e' || p->src[p->pos] == 'E')) {
            p->pos++;
            if (p->pos < p->len && (p->src[p->pos] == '+' || p->src[p->pos] == '-')) p->pos++;
            if (p->pos >= p->len || p->src[p->pos] < '0' || p->src[p->pos] > '9') {
                return SLIME_DB_ERR_INVALID_SQL;
            }
            while (p->pos < p->len && p->src[p->pos] >= '0' && p->src[p->pos] <= '9') p->pos++;
        }
        return buf_push(out, p->src + start, p->pos - start) ? SLIME_DB_OK : SLIME_DB_ERR_OTHER;
    }
    return SLIME_DB_ERR_INVALID_SQL;
}

int slime_store_v1_canon_json(
    const char *input,
    size_t input_len,
    char *out_buf,
    size_t out_cap,
    size_t *out_len
) {
    if ((!input && input_len > 0u) || !out_len) return SLIME_DB_ERR_RANGE;
    if (input_len == 0u || !valid_utf8((const uint8_t *)input, input_len)) {
        return SLIME_DB_ERR_INVALID_SQL;
    }
    jparser_t p = { input, input_len, 0u, 0u };
    byte_buf_t out = {0};
    int rc = jparse_value(&p, &out);
    if (rc == SLIME_DB_OK) {
        jskip_ws(&p);
        if (p.pos != p.len) rc = SLIME_DB_ERR_INVALID_SQL;
    }
    if (rc != SLIME_DB_OK) {
        free(out.data);
        return rc;
    }
    *out_len = out.len;
    if (!out_buf || out.len > out_cap) {
        free(out.data);
        return SLIME_DB_ERR_RANGE;
    }
    if (out.len > 0u) memcpy(out_buf, out.data, out.len);
    free(out.data);
    return SLIME_DB_OK;
}
