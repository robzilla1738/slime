#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
/*
 * Generic C11 rooted Fs capability bridge matching `contracts/v007_ops.toml`.
 * Ambient filesystem access is DENIED by default unless `SLIME_GRANT_FS_ROOT`
 * is set in the environment (optional `SLIME_GRANT_FS_RO`; any non-empty value except `"0"` enables read-only).
 * Zero Net, Store, TLS, or Recorder dependencies.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_io_v1.h"

#include <limits.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>

#ifndef PATH_MAX
#define PATH_MAX 4096
#endif

static slime_io_v1_fs_t *s_fs = NULL;
static pthread_once_t s_fs_once = PTHREAD_ONCE_INIT;

static void init_fs(void) {
    const char *root = getenv("SLIME_GRANT_FS_ROOT");
    if (root && root[0] != '\0') {
        const char *ro_env = getenv("SLIME_GRANT_FS_RO");
        int ro = (ro_env && ro_env[0] != '\0' && strcmp(ro_env, "0") != 0) ? 1 : 0;
        if (slime_io_v1_fs_create_rooted(root, ro, 256u, &s_fs) == SLIME_IO_OK) {
            return;
        }
    }
    (void)slime_io_v1_fs_create_denied(&s_fs);
}

static slime_io_v1_fs_t *cap_fs(void) {
    (void)pthread_once(&s_fs_once, init_fs);
    return s_fs;
}

static char *dup_cstr(const uint8_t *ptr, uint64_t len) {
    if (!ptr || len == 0 || len >= PATH_MAX || memchr(ptr, 0, (size_t)len)) return NULL;
    char *s = (char *)malloc((size_t)len + 1u);
    if (!s) return NULL;
    if (len > 0) memcpy(s, ptr, (size_t)len);
    s[len] = '\0';
    return s;
}

uint32_t slime_cap_fs_open(const uint8_t *path, uint64_t len, uint32_t mode, uint64_t *out_h) {
    char *p = dup_cstr(path, len);
    if (!p) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    slime_io_err_t rc = slime_io_v1_fs_open(cap_fs(), p, mode, out_h);
    free(p);
    return (uint32_t)rc;
}

uint32_t slime_cap_fs_file_read(uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_n) {
    size_t n = 0;
    slime_io_err_t rc = slime_io_v1_fs_file_read(cap_fs(), h, buf, (size_t)cap, &n);
    if (out_n) *out_n = (uint64_t)n;
    return (uint32_t)rc;
}

uint32_t slime_cap_fs_file_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t *out_n) {
    size_t n = 0;
    slime_io_err_t rc = slime_io_v1_fs_file_write(cap_fs(), h, buf, (size_t)len, &n);
    if (out_n) *out_n = (uint64_t)n;
    return (uint32_t)rc;
}

uint32_t slime_cap_fs_file_sync(uint64_t h) {
    return (uint32_t)slime_io_v1_fs_file_sync(cap_fs(), h);
}

uint32_t slime_cap_fs_file_close(uint64_t h) {
    return (uint32_t)slime_io_v1_fs_file_close(cap_fs(), h);
}

uint32_t slime_cap_fs_stat(const uint8_t *path, uint64_t len, uint64_t out_meta[4]) {
    char *p = dup_cstr(path, len);
    if (!p) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    slime_fs_meta_t m;
    memset(&m, 0, sizeof(m));
    slime_io_err_t rc = slime_io_v1_fs_stat(cap_fs(), p, &m);
    free(p);
    if (rc == SLIME_IO_OK && out_meta) {
        out_meta[0] = m.path_hash;
        out_meta[1] = m.dev_inode;
        out_meta[2] = m.size;
        out_meta[3] = m.mtime_ns;
    }
    return (uint32_t)rc;
}

uint32_t slime_cap_fs_rename(
    const uint8_t *from, uint64_t from_len, const uint8_t *to, uint64_t to_len) {
    char *a = dup_cstr(from, from_len);
    char *b = dup_cstr(to, to_len);
    if (!a || !b) {
        free(a);
        free(b);
        return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    }
    slime_io_err_t rc = slime_io_v1_fs_rename(cap_fs(), a, b);
    free(a);
    free(b);
    return (uint32_t)rc;
}

uint32_t slime_cap_fs_sync_dir(const uint8_t *path, uint64_t len) {
    char *p = dup_cstr(path, len);
    if (!p) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    slime_io_err_t rc = slime_io_v1_fs_sync_dir(cap_fs(), p);
    free(p);
    return (uint32_t)rc;
}

uint32_t slime_cap_fs_remove(const uint8_t *path, uint64_t len) {
    char *p = dup_cstr(path, len);
    if (!p) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    slime_io_err_t rc = slime_io_v1_fs_remove(cap_fs(), p);
    free(p);
    return (uint32_t)rc;
}

uint32_t slime_cap_fs_mkdir_all(const uint8_t *path, uint64_t len) {
    char *p = dup_cstr(path, len);
    if (!p) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    slime_io_err_t rc = slime_io_v1_fs_mkdir_all(cap_fs(), p);
    free(p);
    return (uint32_t)rc;
}

uint32_t slime_cap_fs_read_dir(
    const uint8_t *path, uint64_t len, char ***out_names, uint64_t *out_count) {
    char *p = dup_cstr(path, len);
    if (!p) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    char **names = NULL;
    size_t count = 0;
    slime_io_err_t rc = slime_io_v1_fs_read_dir(cap_fs(), p, &names, &count);
    free(p);
    if (out_names) *out_names = names;
    if (out_count) *out_count = (uint64_t)count;
    return (uint32_t)rc;
}

void slime_cap_fs_free_names(char **names, uint64_t count) {
    if (names) slime_io_free_names(names, (size_t)count);
}

uint32_t slime_cap_fs_exists(const uint8_t *path, uint64_t len, uint32_t *out) {
    uint32_t rc = slime_cap_fs_stat(path, len, NULL);
    *out = rc == SLIME_IO_OK;
    return rc == SLIME_IO_ERR_NOT_FOUND ? SLIME_IO_OK : rc;
}

uint32_t slime_cap_fs_write_atomic(
    const uint8_t *path, uint64_t len, const uint8_t *data, uint64_t size) {
    char *p = dup_cstr(path, len);
    if (!p) return SLIME_IO_ERR_INVALID_INPUT;
    slime_io_err_t rc = slime_io_v1_fs_write_atomic(cap_fs(), p, data, size);
    free(p);
    return (uint32_t)rc;
}

void slime_cap_fs_free_buf(uint8_t *data) { free(data); }

uint32_t slime_cap_fs_read_bytes(
    const uint8_t *path, uint64_t len, uint8_t **out, uint64_t *out_len) {
    *out = NULL;
    *out_len = 0;
    uint64_t h;
    uint32_t rc = slime_cap_fs_open(path, len, SLIME_FS_OPEN_READ, &h);
    if (rc != SLIME_IO_OK) return rc;
    const size_t limit = 16u * 1024u * 1024u;
    uint8_t *data = NULL;
    size_t size = 0, capacity = 0;
    for (;;) {
        if (size == capacity) {
            capacity = capacity ? capacity * 2 : 8192;
            if (capacity > limit) capacity = limit + 1;
            uint8_t *grown = realloc(data, capacity);
            if (!grown) { rc = SLIME_IO_ERR_NO_SPACE; break; }
            data = grown;
        }
        size_t n = 0;
        rc = slime_io_v1_fs_file_read(cap_fs(), h, data + size, capacity - size, &n);
        if (rc != SLIME_IO_OK || n == 0) break;
        size += n;
        if (size > limit) { rc = SLIME_IO_ERR_LIMIT_EXCEEDED; break; }
    }
    uint32_t closed = slime_cap_fs_file_close(h);
    if (rc == SLIME_IO_OK) rc = closed;
    if (rc != SLIME_IO_OK) { free(data); return rc; }
    *out = data;
    *out_len = size;
    return SLIME_IO_OK;
}
