#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
/*
 * Versioned v0.0.7 C11 Rooted Fs + Monotonic Clock ABI (`slime_io_v1_*`).
 *
 * Uses `openat` + `O_NOFOLLOW` component-by-component walk from `root_fd`
 * (blocking `..`, absolute paths, and symlink escapes) and generational
 * logical handle IDs `u64((gen << 32) | slot)` (never raw FDs or pointers).
 * Contains ZERO Net/HTTP/WS/TLS symbols.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_io_v1.h"

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <stdio.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

#ifndef PATH_MAX
#define PATH_MAX 4096
#endif

static uint64_t monotonic_now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

uint64_t slime_io_v1_clock_now_ns(void) { return monotonic_now_ns(); }

uint64_t slime_io_v1_clock_unix_ms(void) {
    struct timeval tv;
    if (gettimeofday(&tv, NULL) != 0) return 0;
    return (uint64_t)tv.tv_sec * 1000ULL + (uint64_t)(tv.tv_usec / 1000);
}

uint64_t slime_io_v1_clock_deadline_after_ns(uint64_t now_ns, uint64_t duration_ns) {
    return (duration_ns > UINT64_MAX - now_ns) ? UINT64_MAX : (now_ns + duration_ns);
}

int slime_io_v1_clock_is_expired(uint64_t now_ns, uint64_t deadline_ns) {
    return deadline_ns != UINT64_MAX && now_ns >= deadline_ns;
}

static slime_io_err_t map_errno_v1(int e) {
    switch (e) {
        case ENOENT: return SLIME_IO_ERR_NOT_FOUND;
        case EEXIST: return SLIME_IO_ERR_ALREADY_EXISTS;
        case EACCES:
        case EPERM: return SLIME_IO_ERR_PERMISSION_DENIED;
        case ELOOP: return SLIME_IO_ERR_PATH_ESCAPE;
        case EAGAIN:
#if EWOULDBLOCK != EAGAIN
        case EWOULDBLOCK:
#endif
            return SLIME_IO_ERR_WOULD_BLOCK;
        case ENOSPC: return SLIME_IO_ERR_NO_SPACE;
        case EINVAL: return SLIME_IO_ERR_INVALID_INPUT;
        case ETIMEDOUT: return SLIME_IO_ERR_TIMED_OUT;
        default: return SLIME_IO_ERR_IO;
    }
}

typedef struct {
    int used;
    int exhausted;
    int closing;
    uint32_t in_flight;
    uint32_t gen;
    int fd;
    uint32_t mode;
} fs_slot_t;

struct slime_io_v1_fs {
    pthread_mutex_t mu;
    int granted;
    int readonly;
    int root_fd;
    size_t max_handles;
    size_t live;
    fs_slot_t *slots;
};

static uint64_t fnv1a_cstr(const char *s) {
    uint64_t h = 0xcbf29ce484222325ULL;
    for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
        h ^= (uint64_t)(*p);
        h *= 0x00000100000001b3ULL;
    }
    return h;
}

/* Split relative path, strictly rejecting empty, leading '/', '\\', and '..'. */
static slime_io_err_t validate_rel_path(const char *rel, char *buf, size_t cap, const char **segs, size_t max_segs, size_t *out_n) {
    if (!rel || rel[0] == '\0') return SLIME_IO_ERR_INVALID_INPUT;
    if (rel[0] == '/' || rel[0] == '\\') return SLIME_IO_ERR_PATH_ESCAPE;
    size_t len = strlen(rel);
    if (len >= cap) return SLIME_IO_ERR_INVALID_INPUT;
    memcpy(buf, rel, len + 1);
    size_t n = 0;
    char *p = buf;
    while (*p) {
        while (*p == '/' || *p == '\\') p++;
        if (*p == '\0') break;
        char *start = p;
        while (*p && *p != '/' && *p != '\\') p++;
        char end = *p;
        *p = '\0';
        if (strcmp(start, "..") == 0) return SLIME_IO_ERR_PATH_ESCAPE;
        if (strcmp(start, ".") != 0) {
            if (n >= max_segs) return SLIME_IO_ERR_INVALID_INPUT;
            segs[n++] = start;
        }
        if (end == '\0') break;
        p++;
    }
    *out_n = n;
    return SLIME_IO_OK;
}

/* Walk parent directories with O_DIRECTORY | O_NOFOLLOW from root_fd. */
static slime_io_err_t open_parent_dirat(int root_fd, const char **segs, size_t nsegs, int *out_dirfd, int *out_owned) {
    if (nsegs <= 1) {
        *out_dirfd = root_fd;
        *out_owned = 0;
        return SLIME_IO_OK;
    }
    int cur = root_fd;
    int owned = 0;
    for (size_t i = 0; i + 1 < nsegs; i++) {
        int next = openat(cur, segs[i], O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        if (next < 0) {
            int e = errno;
            if (owned) close(cur);
            return map_errno_v1(e);
        }
        if (owned) close(cur);
        cur = next;
        owned = 1;
    }
    *out_dirfd = cur;
    *out_owned = owned;
    return SLIME_IO_OK;
}

slime_io_err_t slime_io_v1_fs_create_denied(slime_io_v1_fs_t **out_fs) {
    if (!out_fs) return SLIME_IO_ERR_INVALID_INPUT;
    slime_io_v1_fs_t *fs = (slime_io_v1_fs_t *)calloc(1, sizeof(*fs));
    if (!fs) return SLIME_IO_ERR_OTHER;
    if (pthread_mutex_init(&fs->mu, NULL) != 0) { free(fs); return SLIME_IO_ERR_OTHER; }
    fs->root_fd = -1;
    *out_fs = fs;
    return SLIME_IO_OK;
}

slime_io_err_t slime_io_v1_fs_create_rooted(
    const char *root_dir,
    int readonly,
    size_t max_open_handles,
    slime_io_v1_fs_t **out_fs) {
    if (!root_dir || !out_fs || max_open_handles == 0) return SLIME_IO_ERR_INVALID_INPUT;
    int rfd = open(root_dir, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    if (rfd < 0) return map_errno_v1(errno);
    slime_io_v1_fs_t *fs = (slime_io_v1_fs_t *)calloc(1, sizeof(*fs));
    if (!fs) { close(rfd); return SLIME_IO_ERR_OTHER; }
    fs->slots = (fs_slot_t *)calloc(max_open_handles, sizeof(fs_slot_t));
    if (!fs->slots) { close(rfd); free(fs); return SLIME_IO_ERR_OTHER; }
    if (pthread_mutex_init(&fs->mu, NULL) != 0) {
        free(fs->slots);
        close(rfd);
        free(fs);
        return SLIME_IO_ERR_OTHER;
    }
    fs->granted = 1;
    fs->readonly = readonly ? 1 : 0;
    fs->root_fd = rfd;
    fs->max_handles = max_open_handles;
    *out_fs = fs;
    return SLIME_IO_OK;
}

void slime_io_v1_fs_destroy(slime_io_v1_fs_t *fs) {
    if (!fs) return;
    if (fs->slots) {
        for (size_t i = 0; i < fs->max_handles; i++) {
            if ((fs->slots[i].used || fs->slots[i].closing) && fs->slots[i].fd >= 0) close(fs->slots[i].fd);
        }
        free(fs->slots);
    }
    if (fs->root_fd >= 0) close(fs->root_fd);
    pthread_mutex_destroy(&fs->mu);
    free(fs);
}

size_t slime_io_v1_fs_live_handles(const slime_io_v1_fs_t *fs) {
    if (!fs) return 0;
    pthread_mutex_lock(&((slime_io_v1_fs_t *)fs)->mu);
    size_t n = fs->live;
    pthread_mutex_unlock(&((slime_io_v1_fs_t *)fs)->mu);
    return n;
}

static fs_slot_t *lookup_slot_locked(slime_io_v1_fs_t *fs, uint64_t handle) {
    if (!fs || !slime_handle_valid(handle)) return NULL;
    uint32_t slot = slime_handle_slot(handle);
    if (slot > fs->max_handles) return NULL;
    fs_slot_t *s = &fs->slots[slot - 1u];
    if (!s->used || s->closing || s->exhausted || s->gen != slime_handle_gen(handle)) return NULL;
    return s;
}

static void fs_slot_release(slime_io_v1_fs_t *fs, fs_slot_t *s) {
    int close_fd = -1;
    pthread_mutex_lock(&fs->mu);
    if (s->in_flight > 0) s->in_flight--;
    if (s->in_flight == 0 && s->closing) {
        close_fd = s->fd;
        s->fd = -1;
        s->closing = 0;
        if (s->gen == UINT32_MAX) s->exhausted = 1;
        else s->gen++;
        fs->live--;
    }
    pthread_mutex_unlock(&fs->mu);
    if (close_fd >= 0) (void)close(close_fd);
}

slime_io_err_t slime_io_v1_fs_open(
    slime_io_v1_fs_t *fs,
    const char *rel_path,
    uint32_t mode_flags,
    uint64_t *out_handle) {
    if (!fs || !out_handle) return SLIME_IO_ERR_INVALID_INPUT;
    if (!fs->granted) return SLIME_IO_ERR_PERMISSION_DENIED;
    int want_r = (mode_flags & SLIME_FS_OPEN_READ) != 0;
    int want_w = (mode_flags & (SLIME_FS_OPEN_WRITE | SLIME_FS_OPEN_APPEND)) != 0;
    int mut = want_w || (mode_flags & (SLIME_FS_OPEN_CREATE | SLIME_FS_OPEN_TRUNCATE)) != 0;
    if (!want_r && !want_w) return SLIME_IO_ERR_INVALID_INPUT;
    if (mut && fs->readonly) return SLIME_IO_ERR_PERMISSION_DENIED;
    pthread_mutex_lock(&fs->mu);
    int full = (fs->live >= fs->max_handles);
    pthread_mutex_unlock(&fs->mu);
    if (full) return SLIME_IO_ERR_LIMIT_EXCEEDED;

    char pbuf[PATH_MAX];
    const char *segs[64];
    size_t n = 0;
    slime_io_err_t err = validate_rel_path(rel_path, pbuf, sizeof(pbuf), segs, 64, &n);
    if (err != SLIME_IO_OK) return err;
    if (n == 0) return SLIME_IO_ERR_INVALID_INPUT;

    int dfd = -1, owned = 0;
    err = open_parent_dirat(fs->root_fd, segs, n, &dfd, &owned);
    if (err != SLIME_IO_OK) return err;

    int oflags = O_NOFOLLOW | O_CLOEXEC;
    if (want_r && want_w) oflags |= O_RDWR;
    else if (want_w) oflags |= O_WRONLY;
    else oflags |= O_RDONLY;
    if (mode_flags & SLIME_FS_OPEN_CREATE) oflags |= O_CREAT;
    if (mode_flags & SLIME_FS_OPEN_TRUNCATE) oflags |= O_TRUNC;
    if (mode_flags & SLIME_FS_OPEN_APPEND) oflags |= O_APPEND;

    int fd = openat(dfd, segs[n - 1], oflags, 0600);
    int e = errno;
    if (owned) close(dfd);
    if (fd < 0) return map_errno_v1(e);

    pthread_mutex_lock(&fs->mu);
    for (size_t i = 0; i < fs->max_handles; i++) {
        if (!fs->slots[i].used && !fs->slots[i].closing && !fs->slots[i].exhausted) {
            if (fs->slots[i].gen == 0) fs->slots[i].gen = 1;
            fs->slots[i].used = 1;
            fs->slots[i].closing = 0;
            fs->slots[i].in_flight = 0;
            fs->slots[i].fd = fd;
            fs->slots[i].mode = mode_flags;
            fs->live++;
            *out_handle = slime_handle_pack((uint32_t)(i + 1), fs->slots[i].gen);
            pthread_mutex_unlock(&fs->mu);
            return SLIME_IO_OK;
        }
    }
    pthread_mutex_unlock(&fs->mu);
    close(fd);
    return SLIME_IO_ERR_LIMIT_EXCEEDED;
}

slime_io_err_t slime_io_v1_fs_file_read(
    slime_io_v1_fs_t *fs,
    uint64_t handle,
    uint8_t *buf,
    size_t cap,
    size_t *out_read) {
    if (!fs || !out_read || (cap > 0 && !buf)) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&fs->mu);
    fs_slot_t *s = lookup_slot_locked(fs, handle);
    if (!s) { pthread_mutex_unlock(&fs->mu); return SLIME_IO_ERR_STALE_HANDLE; }
    if (!(s->mode & SLIME_FS_OPEN_READ)) { pthread_mutex_unlock(&fs->mu); return SLIME_IO_ERR_PERMISSION_DENIED; }
    int fd = s->fd;
    s->in_flight++;
    pthread_mutex_unlock(&fs->mu);
    ssize_t n;
    do { n = read(fd, buf, cap); } while (n < 0 && errno == EINTR);
    int e = errno;
    fs_slot_release(fs, s);
    if (n < 0) return map_errno_v1(e);
    *out_read = (size_t)n;
    return SLIME_IO_OK;
}

slime_io_err_t slime_io_v1_fs_file_write(
    slime_io_v1_fs_t *fs,
    uint64_t handle,
    const uint8_t *data,
    size_t len,
    size_t *out_written) {
    if (!fs || !out_written || (len > 0 && !data)) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&fs->mu);
    fs_slot_t *s = lookup_slot_locked(fs, handle);
    if (!s) { pthread_mutex_unlock(&fs->mu); return SLIME_IO_ERR_STALE_HANDLE; }
    if (!(s->mode & (SLIME_FS_OPEN_WRITE | SLIME_FS_OPEN_APPEND))) {
        pthread_mutex_unlock(&fs->mu);
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    int fd = s->fd;
    s->in_flight++;
    pthread_mutex_unlock(&fs->mu);
    ssize_t n;
    do { n = write(fd, data, len); } while (n < 0 && errno == EINTR);
    int e = errno;
    fs_slot_release(fs, s);
    if (n < 0) return map_errno_v1(e);
    *out_written = (size_t)n;
    return SLIME_IO_OK;
}

slime_io_err_t slime_io_v1_fs_stat(slime_io_v1_fs_t *fs, const char *rel_path, slime_fs_meta_t *out_meta) {
    if (!fs || !out_meta) return SLIME_IO_ERR_INVALID_INPUT;
    if (!fs->granted) return SLIME_IO_ERR_PERMISSION_DENIED;
    char pbuf[PATH_MAX];
    const char *segs[64];
    size_t n = 0;
    slime_io_err_t err = validate_rel_path(rel_path, pbuf, sizeof(pbuf), segs, 64, &n);
    if (err != SLIME_IO_OK) return err;
    struct stat st;
    int rc;
    if (n == 0) {
        rc = fstat(fs->root_fd, &st);
    } else {
        int dfd = -1, owned = 0;
        err = open_parent_dirat(fs->root_fd, segs, n, &dfd, &owned);
        if (err != SLIME_IO_OK) return err;
        rc = fstatat(dfd, segs[n - 1], &st, AT_SYMLINK_NOFOLLOW);
        int e = errno;
        if (owned) close(dfd);
        if (rc != 0) return map_errno_v1(e);
        if (S_ISLNK(st.st_mode)) return SLIME_IO_ERR_PATH_ESCAPE;
    }
    if (rc != 0) return map_errno_v1(errno);
    out_meta->path_hash = fnv1a_cstr(rel_path);
    uint64_t dev = (uint64_t)st.st_dev;
    out_meta->dev_inode = ((dev << 32) | (dev >> 32)) ^ (uint64_t)st.st_ino;
    out_meta->size = (uint64_t)st.st_size;
#if defined(__APPLE__)
    out_meta->mtime_ns = (uint64_t)st.st_mtimespec.tv_sec * 1000000000ULL + (uint64_t)st.st_mtimespec.tv_nsec;
#elif defined(_WIN32)
    out_meta->mtime_ns = (uint64_t)st.st_mtime * 1000000000ULL;
#else
    out_meta->mtime_ns = (uint64_t)st.st_mtim.tv_sec * 1000000000ULL + (uint64_t)st.st_mtim.tv_nsec;
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_io_v1_fs_file_sync(slime_io_v1_fs_t *fs, uint64_t handle) {
    if (!fs) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&fs->mu);
    fs_slot_t *s = lookup_slot_locked(fs, handle);
    if (!s) { pthread_mutex_unlock(&fs->mu); return SLIME_IO_ERR_STALE_HANDLE; }
    int fd = s->fd;
    s->in_flight++;
    pthread_mutex_unlock(&fs->mu);
    int rc = fsync(fd);
    int e = errno;
    fs_slot_release(fs, s);
    return (rc == 0) ? SLIME_IO_OK : map_errno_v1(e);
}

slime_io_err_t slime_io_v1_fs_rename(slime_io_v1_fs_t *fs, const char *from_rel, const char *to_rel) {
    if (!fs) return SLIME_IO_ERR_INVALID_INPUT;
    if (!fs->granted || fs->readonly) return SLIME_IO_ERR_PERMISSION_DENIED;
    char fbuf[PATH_MAX], tbuf[PATH_MAX];
    const char *fsegs[64], *tsegs[64];
    size_t fn = 0, tn = 0;
    slime_io_err_t err = validate_rel_path(from_rel, fbuf, sizeof(fbuf), fsegs, 64, &fn);
    if (err != SLIME_IO_OK) return err;
    err = validate_rel_path(to_rel, tbuf, sizeof(tbuf), tsegs, 64, &tn);
    if (err != SLIME_IO_OK) return err;
    if (fn == 0 || tn == 0) return SLIME_IO_ERR_INVALID_INPUT;
    int fdfd = -1, fown = 0, tdfd = -1, town = 0;
    err = open_parent_dirat(fs->root_fd, fsegs, fn, &fdfd, &fown);
    if (err != SLIME_IO_OK) return err;
    err = open_parent_dirat(fs->root_fd, tsegs, tn, &tdfd, &town);
    if (err != SLIME_IO_OK) { if (fown) close(fdfd); return err; }
    int rc = renameat(fdfd, fsegs[fn - 1], tdfd, tsegs[tn - 1]);
    int e = errno;
    if (fown) close(fdfd);
    if (town) close(tdfd);
    return (rc == 0) ? SLIME_IO_OK : map_errno_v1(e);
}

slime_io_err_t slime_io_v1_fs_file_close(slime_io_v1_fs_t *fs, uint64_t handle) {
    if (!fs) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&fs->mu);
    fs_slot_t *s = lookup_slot_locked(fs, handle);
    if (!s) {
        pthread_mutex_unlock(&fs->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = s->fd;
    s->used = 0;
    s->closing = 1;
    if (s->in_flight > 0) {
        pthread_mutex_unlock(&fs->mu);
        return SLIME_IO_OK;
    }
    s->fd = -1;
    s->closing = 0;
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    fs->live--;
    pthread_mutex_unlock(&fs->mu);
    return (close(fd) == 0) ? SLIME_IO_OK : map_errno_v1(errno);
}

slime_io_err_t slime_io_v1_fs_sync_dir(slime_io_v1_fs_t *fs, const char *rel_dir) {
    if (!fs) return SLIME_IO_ERR_INVALID_INPUT;
    if (!fs->granted) return SLIME_IO_ERR_PERMISSION_DENIED;
    char pbuf[PATH_MAX];
    const char *segs[64];
    size_t n = 0;
    slime_io_err_t err = validate_rel_path(rel_dir, pbuf, sizeof(pbuf), segs, 64, &n);
    if (err != SLIME_IO_OK) return err;
    int cur = fs->root_fd;
    int owned = 0;
    for (size_t i = 0; i < n; i++) {
        int next = openat(cur, segs[i], O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        if (next < 0) {
            int e = errno;
            if (owned) close(cur);
            return map_errno_v1(e);
        }
        if (owned) close(cur);
        cur = next;
        owned = 1;
    }
    int rc = fsync(cur);
    int e = errno;
    if (owned) close(cur);
    return (rc == 0) ? SLIME_IO_OK : map_errno_v1(e);
}

slime_io_err_t slime_io_v1_fs_remove(slime_io_v1_fs_t *fs, const char *rel_path) {
    if (!fs) return SLIME_IO_ERR_INVALID_INPUT;
    if (!fs->granted || fs->readonly) return SLIME_IO_ERR_PERMISSION_DENIED;
    char pbuf[PATH_MAX];
    const char *segs[64];
    size_t n = 0;
    slime_io_err_t err = validate_rel_path(rel_path, pbuf, sizeof(pbuf), segs, 64, &n);
    if (err != SLIME_IO_OK) return err;
    if (n == 0) return SLIME_IO_ERR_INVALID_INPUT;
    int dfd = -1, owned = 0;
    err = open_parent_dirat(fs->root_fd, segs, n, &dfd, &owned);
    if (err != SLIME_IO_OK) return err;
    struct stat st;
    if (fstatat(dfd, segs[n - 1], &st, AT_SYMLINK_NOFOLLOW) != 0) {
        int e = errno;
        if (owned) close(dfd);
        return map_errno_v1(e);
    }
    int rc = unlinkat(dfd, segs[n - 1], S_ISDIR(st.st_mode) ? AT_REMOVEDIR : 0);
    int e = errno;
    if (owned) close(dfd);
    return (rc == 0) ? SLIME_IO_OK : map_errno_v1(e);
}

slime_io_err_t slime_io_v1_fs_mkdir_all(slime_io_v1_fs_t *fs, const char *rel_dir) {
    if (!fs) return SLIME_IO_ERR_INVALID_INPUT;
    if (!fs->granted || fs->readonly) return SLIME_IO_ERR_PERMISSION_DENIED;
    char pbuf[PATH_MAX];
    const char *segs[64];
    size_t n = 0;
    slime_io_err_t err = validate_rel_path(rel_dir, pbuf, sizeof(pbuf), segs, 64, &n);
    if (err != SLIME_IO_OK) return err;
    int cur = fs->root_fd;
    int owned = 0;
    for (size_t i = 0; i < n; i++) {
        if (mkdirat(cur, segs[i], 0700) != 0 && errno != EEXIST) {
            int e = errno;
            if (owned) close(cur);
            return map_errno_v1(e);
        }
        int next = openat(cur, segs[i], O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        if (next < 0) {
            int e = errno;
            if (owned) close(cur);
            return map_errno_v1(e);
        }
        if (owned) close(cur);
        cur = next;
        owned = 1;
    }
    if (owned) close(cur);
    return SLIME_IO_OK;
}

static int cmp_cstr(const void *a, const void *b) {
    return strcmp(*(const char *const *)a, *(const char *const *)b);
}

slime_io_err_t slime_io_v1_fs_read_dir(slime_io_v1_fs_t *fs, const char *rel_dir, char ***out_names, size_t *out_count) {
    if (!fs || !out_names || !out_count) return SLIME_IO_ERR_INVALID_INPUT;
    if (!fs->granted) return SLIME_IO_ERR_PERMISSION_DENIED;
    char pbuf[PATH_MAX];
    const char *segs[64];
    size_t n = 0;
    slime_io_err_t err = validate_rel_path(rel_dir, pbuf, sizeof(pbuf), segs, 64, &n);
    if (err != SLIME_IO_OK) return err;
    int cur = fs->root_fd;
    int owned = 0;
    for (size_t i = 0; i < n; i++) {
        int next = openat(cur, segs[i], O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
        if (next < 0) {
            int e = errno;
            if (owned) close(cur);
            return map_errno_v1(e);
        }
        if (owned) close(cur);
        cur = next;
        owned = 1;
    }
    int dfd = dup(cur);
    if (owned) close(cur);
    if (dfd < 0) return map_errno_v1(errno);
    DIR *d = fdopendir(dfd);
    if (!d) { int e = errno; close(dfd); return map_errno_v1(e); }
    size_t cap = 16, count = 0;
    char **names = (char **)malloc(cap * sizeof(char *));
    if (!names) { closedir(d); return SLIME_IO_ERR_OTHER; }
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
        if (count == cap) {
            cap *= 2;
            char **next = (char **)realloc(names, cap * sizeof(char *));
            if (!next) { slime_io_free_names(names, count); closedir(d); return SLIME_IO_ERR_OTHER; }
            names = next;
        }
        size_t nl = strlen(ent->d_name);
        names[count] = (char *)malloc(nl + 1);
        if (!names[count]) { slime_io_free_names(names, count); closedir(d); return SLIME_IO_ERR_OTHER; }
        memcpy(names[count], ent->d_name, nl + 1);
        count++;
    }
    closedir(d);
    if (count > 1) qsort(names, count, sizeof(char *), cmp_cstr);
    *out_names = names;
    *out_count = count;
    return SLIME_IO_OK;
}

/* Commit only by rename within the opened parent. The destination is never
 * opened for writing and a collision cannot truncate a pre-existing file. */
slime_io_err_t slime_io_v1_fs_write_atomic(
    slime_io_v1_fs_t *fs, const char *rel_path, const uint8_t *data, uint64_t len) {
    if (!fs || (len && !data)) return SLIME_IO_ERR_INVALID_INPUT;
    if (!fs->granted || fs->readonly) return SLIME_IO_ERR_PERMISSION_DENIED;
    if (len > 16u * 1024u * 1024u) return SLIME_IO_ERR_NO_SPACE;
    char buf[PATH_MAX];
    const char *segs[64];
    size_t n = 0;
    slime_io_err_t rc = validate_rel_path(rel_path, buf, sizeof(buf), segs, 64, &n);
    if (rc != SLIME_IO_OK) return rc;
    if (!n) return SLIME_IO_ERR_INVALID_INPUT;
    int parent = -1, owned = 0;
    rc = open_parent_dirat(fs->root_fd, segs, n, &parent, &owned);
    if (rc != SLIME_IO_OK) return rc;
    const char *dest = segs[n - 1];
    struct stat st;
    if (fstatat(parent, dest, &st, AT_SYMLINK_NOFOLLOW) == 0) {
        if (S_ISLNK(st.st_mode)) rc = SLIME_IO_ERR_PATH_ESCAPE;
        else if (!S_ISREG(st.st_mode)) rc = SLIME_IO_ERR_INVALID_INPUT;
    } else if (errno != ENOENT) rc = map_errno_v1(errno);
    if (rc != SLIME_IO_OK) goto done;
    static atomic_uint serial;
    char tmp[64];
    int fd = -1;
    for (unsigned i = 0; i < 128; ++i) {
        snprintf(tmp, sizeof(tmp), ".slime-%ld-%u.tmp", (long)getpid(),
            atomic_fetch_add_explicit(&serial, 1, memory_order_relaxed));
        if (!strcmp(tmp, dest)) continue;
        fd = openat(parent, tmp, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
        if (fd >= 0) break;
        if (errno != EEXIST) { rc = map_errno_v1(errno); goto done; }
    }
    if (fd < 0) { rc = SLIME_IO_ERR_ALREADY_EXISTS; goto done; }
    size_t pos = 0;
    while (pos < len) {
        ssize_t count = write(fd, data + pos, (size_t)len - pos);
        if (count < 0 && errno == EINTR) continue;
        if (count <= 0) { rc = count ? map_errno_v1(errno) : SLIME_IO_ERR_IO; break; }
        pos += (size_t)count;
    }
    if (rc == SLIME_IO_OK && fsync(fd) != 0) rc = map_errno_v1(errno);
    if (close(fd) != 0 && rc == SLIME_IO_OK) rc = map_errno_v1(errno);
    if (rc == SLIME_IO_OK && renameat(parent, tmp, parent, dest) != 0) rc = map_errno_v1(errno);
    if (rc != SLIME_IO_OK) unlinkat(parent, tmp, 0);
    else if (fsync(parent) != 0) rc = map_errno_v1(errno);
done:
    if (owned) close(parent);
    return rc;
}
