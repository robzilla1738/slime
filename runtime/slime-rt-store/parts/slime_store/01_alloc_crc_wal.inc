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
/* Weak-link preupdate hooks so minimal SQLite builds stay linkable. */
#if defined(SLIME_STORE_RECORDING) && (defined(__linux__) || defined(__APPLE__)) && defined(__GNUC__)
#define SLIME_PREUPDATE 1
#define SQLITE_ENABLE_PREUPDATE_HOOK 1
#endif
#include <sqlite3.h>
#ifdef SLIME_PREUPDATE
#pragma weak sqlite3_preupdate_hook
#pragma weak sqlite3_preupdate_old
#pragma weak sqlite3_preupdate_new
#pragma weak sqlite3_preupdate_count
#ifdef __APPLE__
extern void *sqlite3_preupdate_hook(sqlite3*,void(*)(void*,sqlite3*,int,char const*,char const*,sqlite3_int64,sqlite3_int64),void*); extern int sqlite3_preupdate_old(sqlite3*,int,sqlite3_value**); extern int sqlite3_preupdate_new(sqlite3*,int,sqlite3_value**); extern int sqlite3_preupdate_count(sqlite3*);
#endif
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

static const uint32_t crc32c_nibble[16] = {
    0x00000000u, 0x105ec76fu, 0x20bd8edeu, 0x30e349b1u, 0x417b1dbcu, 0x5125dad3u, 0x61c69362u, 0x7198540du,
    0x82f63b78u, 0x92a8fc17u, 0xa24bb5a6u, 0xb21572c9u, 0xc38d26c4u, 0xd3d3e1abu, 0xe330a81au, 0xf36e6f75u
};

uint32_t slime_crc32c(const uint8_t *data, size_t len) {
    uint32_t crc = 0xffffffffu;
    for (size_t i = 0; i < len; ++i) {
        crc ^= data[i];
        crc = (crc >> 4) ^ crc32c_nibble[crc & 0x0fu];
        crc = (crc >> 4) ^ crc32c_nibble[crc & 0x0fu];
    }
    return ~crc;
}

static void write_le(uint8_t *p, uint64_t v, size_t n) {
    for (size_t i = 0; i < n; ++i) p[i] = (uint8_t)((v >> (i * 8u)) & 0xffu);
}

static uint64_t read_le(const uint8_t *p, size_t n) {
    uint64_t v = 0;
    for (size_t i = 0; i < n; ++i) v |= ((uint64_t)p[i]) << (i * 8u);
    return v;
}

static bool wal_skip_slice(const uint8_t *buf, size_t end, size_t *pos, size_t len_bytes) {
    if (end - *pos < len_bytes) return false;
    size_t n = (size_t)read_le(buf + *pos, len_bytes);
    *pos += len_bytes;
    if (end - *pos < n) return false;
    *pos += n;
    return true;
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
    if (tlen > 0xffffu || key_len > 0xffffffffu || val_len > 0xffffffffu) return 0;
    uint64_t payload_len64 =
        1ULL + 2ULL + (uint64_t)tlen + 4ULL + (uint64_t)key_len + (is_delete ? 0ULL : (4ULL + (uint64_t)val_len));
    if (payload_len64 > 0xffffffffULL || payload_len64 + 24ULL > (uint64_t)out_cap) return 0;
    size_t total = 20u + (size_t)payload_len64 + 4u;
    memcpy(out, "SLMF", 4);
    write_le(out + 4, seq, 8);
    write_le(out + 12, 1u, 4);
    write_le(out + 16, payload_len64, 4);
    size_t pos = 20u;
    out[pos++] = is_delete ? 0x02u : 0x01u;
    write_le(out + pos, tlen, 2);
    pos += 2u;
    memcpy(out + pos, table, tlen);
    pos += tlen;
    write_le(out + pos, key_len, 4);
    pos += 4u;
    if (key_len > 0) {
        memcpy(out + pos, key, key_len);
        pos += key_len;
    }
    if (!is_delete) {
        write_le(out + pos, val_len, 4);
        pos += 4u;
        if (val_len > 0) {
            memcpy(out + pos, val, val_len);
            pos += val_len;
        }
    }
    write_le(out + pos, slime_crc32c(out, pos), 4);
    return total;
}

bool slime_wal_frame_verify(const uint8_t *buf, size_t len, uint64_t *out_seq, size_t *out_consumed) {
    if (!buf || len < 24u || memcmp(buf, "SLMF", 4) != 0) return false;
    uint64_t seq = read_le(buf + 4, 8);
    uint32_t op_count = (uint32_t)read_le(buf + 12, 4);
    uint32_t payload_len = (uint32_t)read_le(buf + 16, 4);
    if ((size_t)payload_len > len - 24u) return false;
    size_t body_end = 20u + (size_t)payload_len;
    if (slime_crc32c(buf, body_end) != (uint32_t)read_le(buf + body_end, 4)) return false;
    size_t pos = 20u;
    for (uint32_t i = 0; i < op_count; ++i) {
        if (pos >= body_end) return false;
        uint8_t tag = buf[pos++];
        if (!wal_skip_slice(buf, body_end, &pos, 2) || !wal_skip_slice(buf, body_end, &pos, 4)) return false;
        if (tag == 0x01u) {
            if (!wal_skip_slice(buf, body_end, &pos, 4)) return false;
        } else if (tag != 0x02u) {
            return false;
        }
    }
    if (pos != body_end) return false;
    if (out_seq) *out_seq = seq;
    if (out_consumed) *out_consumed = body_end + 4u;
    return true;
}
