#include "slime_store.h"

#include <limits.h>
#include <sqlite3.h>
#include <stdlib.h>
#include <string.h>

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
    write_u32_le(out + 16, (uint32_t)payload_len);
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
    uint32_t crc = slime_crc32c(out, pos);
    write_u32_le(out + pos, crc);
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
    if (out_seq) {
        *out_seq = seq;
    }
    if (out_consumed) {
        *out_consumed = body_end + 4u;
    }
    return true;
}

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
    if (!path || !out_db) {
        return SLIME_SQL_ERR_INVALID;
    }
    slime_sqlite_db_t *db = (slime_sqlite_db_t *)calloc(1, sizeof(*db));
    if (!db) {
        return SLIME_SQL_ERR;
    }
    if (sqlite3_open(path, &db->raw) != SQLITE_OK) {
        if (db->raw) {
            sqlite3_close(db->raw);
        }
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
    if (!db) {
        return SLIME_SQL_ERR_INVALID;
    }
    if (db->active_stmts > 0u) {
        return SLIME_SQL_ERR_ACTIVE;
    }
    int rc = sqlite3_close(db->raw);
    if (rc != SQLITE_OK) {
        return SLIME_SQL_ERR;
    }
    free(db);
    return SLIME_SQL_OK;
}

int slime_sqlite_exec(slime_sqlite_db_t *db, const char *sql) {
    if (!db || !db->raw || !sql) {
        return SLIME_SQL_ERR_INVALID;
    }
    char *errmsg = NULL;
    int rc = sqlite3_exec(db->raw, sql, NULL, NULL, &errmsg);
    if (errmsg) {
        sqlite3_free(errmsg);
    }
    return rc == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_prepare(slime_sqlite_db_t *db, const char *sql, slime_sqlite_stmt_t **out_stmt) {
    if (!db || !db->raw || !sql || !out_stmt) {
        return SLIME_SQL_ERR_INVALID;
    }
    slime_sqlite_stmt_t *stmt = (slime_sqlite_stmt_t *)calloc(1, sizeof(*stmt));
    if (!stmt) {
        return SLIME_SQL_ERR;
    }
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

static bool stmt_live(const slime_sqlite_stmt_t *stmt) {
    return stmt && !stmt->finalized && stmt->raw;
}

int slime_sqlite_bind_i64(slime_sqlite_stmt_t *stmt, int idx, int64_t val) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    return sqlite3_bind_int64(stmt->raw, idx, (sqlite3_int64)val) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_f64(slime_sqlite_stmt_t *stmt, int idx, double val) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    return sqlite3_bind_double(stmt->raw, idx, val) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_bind_text(slime_sqlite_stmt_t *stmt, int idx, const char *text, size_t len) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    if ((!text && len > 0) || len > (size_t)INT_MAX) {
        return SLIME_SQL_ERR_INVALID;
    }
    return sqlite3_bind_text(stmt->raw, idx, text ? text : "", (int)len, SQLITE_TRANSIENT) == SQLITE_OK
        ? SLIME_SQL_OK
        : SLIME_SQL_ERR;
}

int slime_sqlite_bind_blob(slime_sqlite_stmt_t *stmt, int idx, const uint8_t *data, size_t len) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    if ((!data && len > 0) || len > (size_t)INT_MAX) {
        return SLIME_SQL_ERR_INVALID;
    }
    return sqlite3_bind_blob(stmt->raw, idx, data ? data : (const uint8_t *)"", (int)len, SQLITE_TRANSIENT) == SQLITE_OK
        ? SLIME_SQL_OK
        : SLIME_SQL_ERR;
}

int slime_sqlite_bind_null(slime_sqlite_stmt_t *stmt, int idx) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    return sqlite3_bind_null(stmt->raw, idx) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

int slime_sqlite_step(slime_sqlite_stmt_t *stmt) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    int rc = sqlite3_step(stmt->raw);
    if (rc == SQLITE_ROW) {
        return SLIME_SQL_ROW;
    }
    if (rc == SQLITE_DONE) {
        return SLIME_SQL_DONE;
    }
    return SLIME_SQL_ERR;
}

int slime_sqlite_reset(slime_sqlite_stmt_t *stmt) {
    if (!stmt_live(stmt)) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    return sqlite3_reset(stmt->raw) == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}

bool slime_sqlite_col_is_null(const slime_sqlite_stmt_t *stmt, int col) {
    if (!stmt_live(stmt)) {
        return true;
    }
    return sqlite3_column_type(stmt->raw, col) == SQLITE_NULL;
}

int64_t slime_sqlite_col_i64(const slime_sqlite_stmt_t *stmt, int col) {
    if (!stmt_live(stmt)) {
        return 0;
    }
    return (int64_t)sqlite3_column_int64(stmt->raw, col);
}

double slime_sqlite_col_f64(const slime_sqlite_stmt_t *stmt, int col) {
    if (!stmt_live(stmt)) {
        return 0.0;
    }
    return sqlite3_column_double(stmt->raw, col);
}

const char *slime_sqlite_col_text(const slime_sqlite_stmt_t *stmt, int col, size_t *out_len) {
    if (!stmt_live(stmt)) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    const unsigned char *p = sqlite3_column_text(stmt->raw, col);
    if (out_len) {
        *out_len = (size_t)sqlite3_column_bytes(stmt->raw, col);
    }
    return (const char *)p;
}

const uint8_t *slime_sqlite_col_blob(const slime_sqlite_stmt_t *stmt, int col, size_t *out_len) {
    if (!stmt_live(stmt)) {
        if (out_len) *out_len = 0;
        return NULL;
    }
    const uint8_t *p = (const uint8_t *)sqlite3_column_blob(stmt->raw, col);
    if (out_len) {
        *out_len = (size_t)sqlite3_column_bytes(stmt->raw, col);
    }
    return p;
}

int slime_sqlite_finalize(slime_sqlite_stmt_t *stmt) {
    if (!stmt) {
        return SLIME_SQL_ERR_INVALID;
    }
    if (stmt->finalized) {
        return SLIME_SQL_ERR_FINALIZED;
    }
    int rc = sqlite3_finalize(stmt->raw);
    stmt->raw = NULL;
    stmt->finalized = true;
    if (stmt->db && stmt->db->active_stmts > 0u) {
        stmt->db->active_stmts -= 1u;
    }
    free(stmt);
    return rc == SQLITE_OK ? SLIME_SQL_OK : SLIME_SQL_ERR;
}
