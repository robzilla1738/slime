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

#ifdef SLIME_HAS_TASKS
#include <stdatomic.h>
extern int slime_task_run_blocking_current(
    int (*fn)(void *ctx), void *ctx, void (*destroy)(void *ctx), uint64_t deadline_ns, int *out_rc);
#endif

#ifndef PATH_MAX
#define PATH_MAX 4096
#endif
#define SLIME_FS_BUF_MAX (16u * 1024u * 1024u)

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

static slime_io_err_t fs_read_all(slime_io_v1_fs_t *fs, const char *path, uint8_t **out_buf, size_t *out_n) {
    uint64_t fh = 0;
    slime_io_err_t rc = slime_io_v1_fs_open(fs, path, SLIME_FS_OPEN_READ, &fh);
    if (rc != SLIME_IO_OK) return rc;
    uint8_t *data = NULL;
    size_t size = 0, cap = 0;
    for (;;) {
        if (size == cap) {
            cap = cap ? cap * 2u : 8192u;
            if (cap > SLIME_FS_BUF_MAX) cap = SLIME_FS_BUF_MAX + 1u;
            uint8_t *g = (uint8_t *)realloc(data, cap);
            if (!g) { rc = SLIME_IO_ERR_NO_SPACE; break; }
            data = g;
        }
        size_t n = 0;
        rc = slime_io_v1_fs_file_read(fs, fh, data + size, cap - size, &n);
        if (rc != SLIME_IO_OK || n == 0) break;
        size += n;
        if (size > SLIME_FS_BUF_MAX) { rc = SLIME_IO_ERR_LIMIT_EXCEEDED; break; }
    }
    slime_io_err_t cl = slime_io_v1_fs_file_close(fs, fh);
    if (rc == SLIME_IO_OK) rc = cl;
    if (rc != SLIME_IO_OK) {
        free(data);
        *out_buf = NULL;
        *out_n = 0;
        return rc;
    }
    *out_buf = data;
    *out_n = size;
    return SLIME_IO_OK;
}

#ifdef SLIME_HAS_TASKS
typedef struct {
    _Atomic int refs;
    int kind; /* 0 read, 1 write, 2 sync, 3 sync_dir, 4 write_atomic, 5 read_bytes */
    slime_io_v1_fs_t *fs;
    uint64_t h;
    char *path;
    uint8_t *buf;
    size_t len;
    size_t out_n;
    slime_io_err_t rc;
} fs_blk_job_t;

static void fs_blk_unref(void *ptr) {
    fs_blk_job_t *j = (fs_blk_job_t *)ptr;
    if (atomic_fetch_sub_explicit(&j->refs, 1, memory_order_acq_rel) == 1) {
        free(j->path);
        free(j->buf);
        free(j);
    }
}

static int fs_blk_run(void *ptr) {
    fs_blk_job_t *j = (fs_blk_job_t *)ptr;
    switch (j->kind) {
        case 0:
            j->rc = slime_io_v1_fs_file_read(j->fs, j->h, j->buf, j->len, &j->out_n);
            break;
        case 1:
            j->rc = slime_io_v1_fs_file_write(j->fs, j->h, j->buf, j->len, &j->out_n);
            break;
        case 2:
            j->rc = slime_io_v1_fs_file_sync(j->fs, j->h);
            break;
        case 3:
            j->rc = slime_io_v1_fs_sync_dir(j->fs, j->path);
            break;
        case 4:
            j->rc = slime_io_v1_fs_write_atomic(j->fs, j->path, j->buf, (uint64_t)j->len);
            break;
        default:
            j->rc = fs_read_all(j->fs, j->path, &j->buf, &j->out_n);
            break;
    }
    return 0;
}

static uint32_t fs_blk_err(int brc) {
    if (brc == -2) return (uint32_t)SLIME_IO_ERR_TIMED_OUT;
    if (brc == -3) return (uint32_t)SLIME_IO_ERR_LIMIT_EXCEEDED;
    return (uint32_t)SLIME_IO_ERR_IO;
}

static uint32_t fs_blk_call(
    int kind, uint64_t h, char *path, size_t buf_len,
    const uint8_t *src, uint8_t *dst, uint8_t **take_buf, uint64_t *out_n) {
    fs_blk_job_t *j = (fs_blk_job_t *)calloc(1, sizeof(*j));
    if (!j) { free(path); return (uint32_t)SLIME_IO_ERR_NO_SPACE; }
    atomic_init(&j->refs, 2);
    j->kind = kind;
    j->fs = cap_fs();
    j->h = h;
    j->path = path;
    j->len = buf_len;
    if (buf_len > 0) {
        j->buf = (uint8_t *)malloc(buf_len);
        if (!j->buf) { free(path); free(j); return (uint32_t)SLIME_IO_ERR_NO_SPACE; }
        if (src) memcpy(j->buf, src, buf_len);
    }
    int rc = 0;
    int brc = slime_task_run_blocking_current(fs_blk_run, j, fs_blk_unref, UINT64_MAX, &rc);
    if (brc != 0) { fs_blk_unref(j); return fs_blk_err(brc); }
    slime_io_err_t res = j->rc;
    if (dst && res == SLIME_IO_OK && j->out_n > 0) memcpy(dst, j->buf, j->out_n);
    if (take_buf && res == SLIME_IO_OK) { *take_buf = j->buf; j->buf = NULL; }
    if (out_n) *out_n = (uint64_t)j->out_n;
    fs_blk_unref(j);
    return (uint32_t)res;
}
#endif

uint32_t slime_cap_fs_file_read(uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_n) {
#ifdef SLIME_HAS_TASKS
    if (cap > SLIME_FS_BUF_MAX) return (uint32_t)SLIME_IO_ERR_LIMIT_EXCEEDED;
    if (cap > 0 && !buf) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    return fs_blk_call(0, h, NULL, (size_t)cap, NULL, buf, NULL, out_n);
#else
    size_t n = 0;
    slime_io_err_t rc = slime_io_v1_fs_file_read(cap_fs(), h, buf, (size_t)cap, &n);
    if (out_n) *out_n = (uint64_t)n;
    return (uint32_t)rc;
#endif
}

uint32_t slime_cap_fs_file_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t *out_n) {
#ifdef SLIME_HAS_TASKS
    if (len > SLIME_FS_BUF_MAX) return (uint32_t)SLIME_IO_ERR_LIMIT_EXCEEDED;
    if (len > 0 && !buf) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    return fs_blk_call(1, h, NULL, (size_t)len, buf, NULL, NULL, out_n);
#else
    size_t n = 0;
    slime_io_err_t rc = slime_io_v1_fs_file_write(cap_fs(), h, buf, (size_t)len, &n);
    if (out_n) *out_n = (uint64_t)n;
    return (uint32_t)rc;
#endif
}

uint32_t slime_cap_fs_file_sync(uint64_t h) {
#ifdef SLIME_HAS_TASKS
    return fs_blk_call(2, h, NULL, 0, NULL, NULL, NULL, NULL);
#else
    return (uint32_t)slime_io_v1_fs_file_sync(cap_fs(), h);
#endif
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
    if (!a || !b) { free(a); free(b); return (uint32_t)SLIME_IO_ERR_INVALID_INPUT; }
    slime_io_err_t rc = slime_io_v1_fs_rename(cap_fs(), a, b);
    free(a);
    free(b);
    return (uint32_t)rc;
}

uint32_t slime_cap_fs_sync_dir(const uint8_t *path, uint64_t len) {
    char *p = dup_cstr(path, len);
    if (!p) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
#ifdef SLIME_HAS_TASKS
    return fs_blk_call(3, 0, p, 0, NULL, NULL, NULL, NULL);
#else
    slime_io_err_t rc = slime_io_v1_fs_sync_dir(cap_fs(), p);
    free(p);
    return (uint32_t)rc;
#endif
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
    if (!out) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
    uint32_t rc = slime_cap_fs_stat(path, len, NULL); *out = rc == SLIME_IO_OK;
    return rc == SLIME_IO_ERR_NOT_FOUND ? SLIME_IO_OK : rc;
}

uint32_t slime_cap_fs_write_atomic(
    const uint8_t *path, uint64_t len, const uint8_t *data, uint64_t size) {
    char *p = dup_cstr(path, len);
    if (!p) return SLIME_IO_ERR_INVALID_INPUT;
#ifdef SLIME_HAS_TASKS
    if (size > 0 && !data) { free(p); return (uint32_t)SLIME_IO_ERR_INVALID_INPUT; }
    if (size > SLIME_FS_BUF_MAX) { free(p); return (uint32_t)SLIME_IO_ERR_NO_SPACE; }
    return fs_blk_call(4, 0, p, (size_t)size, data, NULL, NULL, NULL);
#else
    slime_io_err_t rc = slime_io_v1_fs_write_atomic(cap_fs(), p, data, size);
    free(p);
    return (uint32_t)rc;
#endif
}

void slime_cap_fs_free_buf(uint8_t *data) { free(data); }

uint32_t slime_cap_fs_read_bytes(
    const uint8_t *path, uint64_t len, uint8_t **out, uint64_t *out_len) {
    *out = NULL;
    *out_len = 0;
    char *p = dup_cstr(path, len);
    if (!p) return (uint32_t)SLIME_IO_ERR_INVALID_INPUT;
#ifdef SLIME_HAS_TASKS
    return fs_blk_call(5, 0, p, 0, NULL, NULL, out, out_len);
#else
    uint8_t *data = NULL;
    size_t size = 0;
    slime_io_err_t rc = fs_read_all(cap_fs(), p, &data, &size);
    free(p);
    if (rc == SLIME_IO_OK) {
        *out = data;
        *out_len = (uint64_t)size;
    }
    return (uint32_t)rc;
#endif
}
