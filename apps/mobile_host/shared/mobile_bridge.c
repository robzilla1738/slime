#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif

#include "mobile_bridge.h"

#include <errno.h>
#include <fcntl.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#include "mobile_core.h"

struct MobileHost {
    MobileState core;
    MobileHostCallbacks cbs;
    char storage_dir[MOBILE_PATH_MAX];
    char platform_name[32];
    MobileTraceEvent ring[MOBILE_RING_CAP];
    uint64_t next_seq;
    uint64_t dropped_events;
    uint64_t first_dropped_seq;
    uint64_t last_dropped_seq;
    uint32_t event_head;
    uint32_t event_count;
    atomic_int exporting_crash;
};

static int map_slime_err_to_errno(uint32_t code) {
    switch (code) {
    case 0u: return 0;
    case 1u: return -EFBIG;    /* ERR_FULL */
    case 2u: return -EINVAL;   /* ERR_BOUNDS */
    case 3u: return -EILSEQ;   /* ERR_INVALID_UTF8 */
    case 4u: return -ENOENT;   /* ERR_NO_UNDO */
    case 5u: return -ENOENT;   /* ERR_NO_REDO */
    case 6u: return -EBADMSG;  /* ERR_BAD_SNAPSHOT */
    case 7u: return -EBADMSG;  /* ERR_CHECKSUM */
    case 8u: return -EACCES;   /* ERR_CAP_DENIED */
    case 9u: return -EAGAIN;   /* ERR_WRITE_CONFLICT */
    case 10u: return -EINVAL;  /* ERR_JOB_NOT_RUNNING */
    default: return -EIO;
    }
}

static uint64_t default_monotonic_ns(void *ctx) {
    (void)ctx;
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0;
    }
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

uint64_t mobile_host_fnv1a64(const uint8_t *data, size_t len) {
    uint64_t h = 0xcbf29ce484222325ULL;
    for (size_t i = 0; i < len; i++) {
        h ^= (uint64_t)data[i];
        h *= 0x00000100000001b3ULL;
    }
    return h;
}

static void put_u16_le(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
}

static void put_u32_le(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
    p[2] = (uint8_t)((v >> 16) & 0xffu);
    p[3] = (uint8_t)((v >> 24) & 0xffu);
}

static void put_u64_le(uint8_t *p, uint64_t v) {
    put_u32_le(p, (uint32_t)(v & 0xffffffffULL));
    put_u32_le(p + 4, (uint32_t)((v >> 32) & 0xffffffffULL));
}

static const char *event_kind_name(uint16_t kind) {
    switch (kind) {
    case MOBILE_EV_CAP_CALL: return "cap_call";
    case MOBILE_EV_CANCEL: return "cancel";
    case MOBILE_EV_REQUEST_START: return "request_start";
    case MOBILE_EV_TX_COMMIT_INTENT: return "tx_commit_intent";
    case MOBILE_EV_TX_OUTCOME: return "tx_outcome";
    case MOBILE_EV_RESPONSE_SENT: return "response_sent";
    case MOBILE_EV_RECORD_GAP: return "record_gap";
    case MOBILE_EV_HANDLE_OPEN: return "handle_open";
    case MOBILE_EV_HANDLE_CLOSE: return "handle_close";
    default: return "cap_call";
    }
}

/* Async-signal-safe minimal string/u64 writer (zero snprintf, zero heap). */
typedef struct StrBuf {
    char *buf;
    size_t cap;
    size_t len;
    int overflow;
} StrBuf;

static void sb_append_bytes(StrBuf *sb, const char *s, size_t n) {
    if (sb->overflow) return;
    if (sb->len + n >= sb->cap) {
        sb->overflow = 1;
        return;
    }
    memcpy(sb->buf + sb->len, s, n);
    sb->len += n;
    sb->buf[sb->len] = '\0';
}

static void sb_append_str(StrBuf *sb, const char *s) {
    if (!s) return;
    sb_append_bytes(sb, s, strlen(s));
}

static void sb_append_json_esc(StrBuf *sb, const char *s) {
    if (!s) return;
    for (size_t i = 0; s[i] != '\0'; i++) {
        unsigned char c = (unsigned char)s[i];
        if (c == '"' || c == '\\') {
            char pair[2] = { '\\', (char)c };
            sb_append_bytes(sb, pair, 2);
        } else if (c < 0x20u) {
            char sp = ' ';
            sb_append_bytes(sb, &sp, 1);
        } else {
            char ch = (char)c;
            sb_append_bytes(sb, &ch, 1);
        }
    }
}

static void sb_append_u64(StrBuf *sb, uint64_t v) {
    char tmp[32];
    size_t n = 0;
    if (v == 0) {
        tmp[n++] = '0';
    } else {
        char rev[32];
        size_t rn = 0;
        while (v > 0) {
            rev[rn++] = (char)('0' + (v % 10u));
            v /= 10u;
        }
        while (rn > 0) {
            tmp[n++] = rev[--rn];
        }
    }
    sb_append_bytes(sb, tmp, n);
}

static int write_all(int fd, const uint8_t *buf, size_t len) {
    size_t off = 0;
    while (off < len) {
        ssize_t n = write(fd, buf + off, len - off);
        if (n < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        off += (size_t)n;
    }
    return 0;
}

static int fsync_dir_of(const char *path) {
    char dir[MOBILE_PATH_MAX];
    const char *slash = strrchr(path, '/');
    if (!slash) {
        dir[0] = '.';
        dir[1] = '\0';
    } else if (slash == path) {
        dir[0] = '/';
        dir[1] = '\0';
    } else {
        size_t n = (size_t)(slash - path);
        if (n >= sizeof(dir)) return -ENAMETOOLONG;
        memcpy(dir, path, n);
        dir[n] = '\0';
    }
    int dfd = open(dir, O_RDONLY);
    if (dfd < 0) return -errno;
    int rc = fsync(dfd);
    int saved = errno;
    close(dfd);
    return rc == 0 ? 0 : -saved;
}

static int join_path(char *out, size_t cap, const char *dir, const char *name) {
    if (!out || !dir || !name || cap == 0) return -EINVAL;
    int n = snprintf(out, cap, "%s/%s", dir, name);
    if (n < 0 || (size_t)n >= cap) return -ENAMETOOLONG;
    return 0;
}

static void safe_copy(char *dst, size_t cap, const char *src) {
    if (!dst || cap == 0) return;
    if (!src) {
        dst[0] = '\0';
        return;
    }
    size_t n = strlen(src);
    if (n >= cap) n = cap - 1;
    memcpy(dst, src, n);
    dst[n] = '\0';
}

static int append_suffix(char *out, size_t cap, const char *base, const char *suffix) {
    size_t bl = strlen(base);
    size_t sl = strlen(suffix);
    if (bl + sl + 1 > cap) return -ENAMETOOLONG;
    memcpy(out, base, bl);
    memcpy(out + bl, suffix, sl);
    out[bl + sl] = '\0';
    return 0;
}

void mobile_host_record_event(
    MobileHost *host,
    uint16_t kind,
    const char *request_id,
    const char *label,
    uint64_t code) {
    if (!host) return;
    if (host->event_count == MOBILE_RING_CAP) {
        uint64_t evicted = host->ring[host->event_head].seq;
        if (host->dropped_events == 0) host->first_dropped_seq = evicted;
        host->last_dropped_seq = evicted;
        host->dropped_events++;
    } else {
        host->event_count++;
    }
    MobileTraceEvent *ev = &host->ring[host->event_head];
    host->event_head = (host->event_head + 1u) % MOBILE_RING_CAP;
    ev->seq = host->next_seq++;
    ev->kind = kind;
    ev->task_id = 1u;
    ev->monotonic_ns = host->cbs.monotonic_ns
        ? host->cbs.monotonic_ns(host->cbs.ctx)
        : default_monotonic_ns(NULL);
    ev->code = code;
    safe_copy(ev->request_id, sizeof(ev->request_id), request_id ? request_id : "mobile");
    safe_copy(ev->label, sizeof(ev->label), label ? label : "event");
}

MobileHost *mobile_host_create(
    const char *storage_dir,
    const char *platform_name,
    const MobileHostCallbacks *cbs) {
    if (storage_dir && strlen(storage_dir) >= MOBILE_PATH_MAX - 1) return NULL;
    MobileHost *host = (MobileHost *)calloc(1, sizeof(MobileHost));
    if (!host) return NULL;
    mobile_core_init(&host->core);
    if (cbs) host->cbs = *cbs;
    safe_copy(host->storage_dir, sizeof(host->storage_dir), storage_dir ? storage_dir : ".");
    safe_copy(host->platform_name, sizeof(host->platform_name), platform_name ? platform_name : "unknown");
    host->next_seq = 1u;
    atomic_init(&host->exporting_crash, 0);
    mobile_host_record_event(host, MOBILE_EV_REQUEST_START, "boot", host->platform_name, 0u);
    return host;
}

void mobile_host_destroy(MobileHost *host) {
    if (!host) return;
    free(host);
}

uint32_t mobile_host_doc_insert(MobileHost *host, const uint8_t *utf8, size_t len) {
    if (!host || (len > 0 && !utf8)) return 2u; /* ERR_BOUNDS */
    SlimeSlice_U8 s = { .ptr = utf8, .len = len };
    uint32_t rc = mobile_doc_insert(&host->core, s);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "doc", "insert", rc);
    return rc;
}

uint32_t mobile_host_doc_backspace(MobileHost *host) {
    if (!host) return 2u;
    uint32_t rc = mobile_doc_backspace(&host->core);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "doc", "backspace", rc);
    return rc;
}

uint32_t mobile_host_doc_undo(MobileHost *host) {
    if (!host) return 2u;
    uint32_t rc = mobile_doc_undo(&host->core);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "doc", "undo", rc);
    return rc;
}

uint32_t mobile_host_doc_redo(MobileHost *host) {
    if (!host) return 2u;
    uint32_t rc = mobile_doc_redo(&host->core);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "doc", "redo", rc);
    return rc;
}

uint32_t mobile_host_doc_set_cursor(MobileHost *host, uint32_t pos) {
    if (!host) return 0u;
    return mobile_doc_set_cursor(&host->core, pos);
}

size_t mobile_host_doc_read(const MobileHost *host, uint8_t *out, size_t cap) {
    if (!host || (cap > 0 && !out)) return 0u;
    SlimeMutSlice_U8 s = { .ptr = out, .len = cap };
    return (size_t)mobile_doc_read(&host->core, s);
}

uint64_t mobile_host_doc_checksum(const MobileHost *host) {
    return host ? mobile_doc_checksum(&host->core) : 0u;
}

uint32_t mobile_host_doc_dirty(const MobileHost *host) { return host ? host->core.dirty : 0u; }
uint32_t mobile_host_doc_revision(const MobileHost *host) { return host ? host->core.revision : 0u; }
uint32_t mobile_host_doc_saved_revision(const MobileHost *host) { return host ? host->core.saved_revision : 0u; }
uint32_t mobile_host_doc_line_count(const MobileHost *host) { return host ? mobile_doc_line_count(&host->core) : 0u; }

uint32_t mobile_host_doc_search_count(const MobileHost *host, const uint8_t *needle, size_t len) {
    if (!host || (len > 0 && !needle)) return 0u;
    SlimeSlice_U8 s = { .ptr = needle, .len = len };
    return mobile_doc_search_count(&host->core, s);
}

static int read_entire_file(const char *path, uint8_t *out, size_t cap, size_t *out_len) {
    if (!path || !out || !out_len) return -EINVAL;
    int fd = open(path, O_RDONLY);
    if (fd < 0) return -errno;
    size_t total = 0;
    while (total < cap) {
        ssize_t n = read(fd, out + total, cap - total);
        if (n < 0) {
            if (errno == EINTR) continue;
            int saved = errno;
            close(fd);
            return -saved;
        }
        if (n == 0) break;
        total += (size_t)n;
    }
    if (total == cap) {
        uint8_t extra = 0;
        ssize_t n = read(fd, &extra, 1);
        if (n > 0) {
            close(fd);
            return -EFBIG;
        }
    }
    close(fd);
    *out_len = total;
    return 0;
}

int mobile_host_save_atomic(MobileHost *host, int fault_stage, uint64_t *out_disk_checksum) {
    if (!host) return -EINVAL;
    char final_path[MOBILE_PATH_MAX];
    char tmp_path[MOBILE_PATH_MAX];
    int prc = join_path(final_path, sizeof(final_path), host->storage_dir, "note.txt");
    if (prc != 0) return prc;
    prc = join_path(tmp_path, sizeof(tmp_path), host->storage_dir, "note.txt.tmp");
    if (prc != 0) return prc;

    uint32_t begin_rc = mobile_write_begin(&host->core);
    if (begin_rc != 0u) {
        mobile_host_record_event(host, MOBILE_EV_RECORD_GAP, "save", "cap_denied", begin_rc);
        return map_slime_err_to_errno(begin_rc);
    }
    mobile_host_record_event(host, MOBILE_EV_TX_COMMIT_INTENT, "save", "stage", host->core.revision);

    uint8_t buf[MOBILE_DOC_CAP];
    size_t doc_len = mobile_host_doc_read(host, buf, sizeof(buf));
    int fd = open(tmp_path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (fd < 0) {
        (void)mobile_write_abort(&host->core);
        return -errno;
    }

    if (fault_stage == MOBILE_FAULT_MID_TEMP) {
        size_t partial = doc_len / 2;
        if (partial > 0) (void)write_all(fd, buf, partial);
        close(fd);
        mobile_host_set_lifecycle(host, 2u); /* LIFE_BACKGROUND */
        mobile_host_record_event(host, MOBILE_EV_RECORD_GAP, "save", "fault_mid_temp", partial);
        if (out_disk_checksum) *out_disk_checksum = 0;
        return -ECANCELED;
    }

    if (write_all(fd, buf, doc_len) != 0 || fsync(fd) != 0) {
        int saved = errno ? -errno : -EIO;
        close(fd);
        unlink(tmp_path);
        (void)mobile_write_abort(&host->core);
        return saved;
    }
    close(fd);

    if (fault_stage == MOBILE_FAULT_PRE_RENAME) {
        mobile_host_set_lifecycle(host, 2u);
        mobile_host_record_event(host, MOBILE_EV_RECORD_GAP, "save", "fault_pre_rename", doc_len);
        if (out_disk_checksum) *out_disk_checksum = mobile_host_fnv1a64(buf, doc_len);
        return -ECANCELED;
    }

    if (rename(tmp_path, final_path) != 0) {
        int saved = errno ? -errno : -EIO;
        unlink(tmp_path);
        (void)mobile_write_abort(&host->core);
        return saved;
    }
    (void)fsync_dir_of(final_path);

    uint64_t disk_csum = mobile_host_fnv1a64(buf, doc_len);
    if (out_disk_checksum) *out_disk_checksum = disk_csum;

    if (fault_stage == MOBILE_FAULT_POST_RENAME) {
        mobile_host_set_lifecycle(host, 2u);
        mobile_host_record_event(host, MOBILE_EV_RECORD_GAP, "save", "fault_post_rename", disk_csum);
        return -ECANCELED;
    }

    uint32_t commit_rc = mobile_write_commit(&host->core, disk_csum);
    if (commit_rc != 0u) return map_slime_err_to_errno(commit_rc);
    mobile_host_record_event(host, MOBILE_EV_TX_OUTCOME, "save", "committed", host->core.saved_revision);
    return 0;
}

int mobile_host_load_saved_doc(MobileHost *host, uint8_t *out, size_t cap, size_t *out_len) {
    if (!host) return -EINVAL;
    char final_path[MOBILE_PATH_MAX];
    int prc = join_path(final_path, sizeof(final_path), host->storage_dir, "note.txt");
    if (prc != 0) return prc;
    return read_entire_file(final_path, out, cap, out_len);
}

uint32_t mobile_host_recover_write(MobileHost *host) {
    if (!host) return 2u;
    if (host->core.journal.phase != 1u && host->core.journal.phase != 2u) {
        return 0u;
    }
    char final_path[MOBILE_PATH_MAX];
    char tmp_path[MOBILE_PATH_MAX];
    if (join_path(final_path, sizeof(final_path), host->storage_dir, "note.txt") != 0 ||
        join_path(tmp_path, sizeof(tmp_path), host->storage_dir, "note.txt.tmp") != 0) {
        return 2u;
    }

    uint8_t buf[MOBILE_DOC_CAP];
    size_t len = 0;
    uint32_t has_staged = 0;
    uint64_t disk_csum = 0;

    if (read_entire_file(final_path, buf, sizeof(buf), &len) == 0) {
        uint64_t c = mobile_host_fnv1a64(buf, len);
        if (len == (size_t)host->core.journal.staged_len && c == host->core.journal.staged_checksum) {
            has_staged = 1;
            disk_csum = c;
        }
    }
    if (!has_staged && read_entire_file(tmp_path, buf, sizeof(buf), &len) == 0) {
        uint64_t c = mobile_host_fnv1a64(buf, len);
        /* Never promote a 0-byte orphan tmp file over a committed document. */
        if (len > 0 && len == (size_t)host->core.journal.staged_len && c == host->core.journal.staged_checksum) {
            if (rename(tmp_path, final_path) == 0) {
                (void)fsync_dir_of(final_path);
                has_staged = 1;
                disk_csum = c;
            }
        } else {
            unlink(tmp_path);
        }
    }
    uint32_t rc = mobile_write_recover(&host->core, has_staged, disk_csum);
    mobile_host_record_event(host, MOBILE_EV_TX_OUTCOME, "recover", has_staged ? "recovered_commit" : "rolled_back", rc);
    return rc;
}

size_t mobile_host_snapshot_encode(const MobileHost *host, uint8_t *out, size_t cap) {
    if (!host || (cap > 0 && !out)) return 0u;
    SlimeMutSlice_U8 s = { .ptr = out, .len = cap };
    return (size_t)mobile_snapshot_encode(&host->core, s);
}

uint32_t mobile_host_snapshot_decode(MobileHost *host, const uint8_t *data, size_t len) {
    if (!host || (len > 0 && !data)) return 6u;
    SlimeSlice_U8 s = { .ptr = data, .len = len };
    return mobile_snapshot_decode(&host->core, s);
}

int mobile_host_save_snapshot(MobileHost *host) {
    if (!host) return -EINVAL;
    char final_path[MOBILE_PATH_MAX];
    char tmp_path[MOBILE_PATH_MAX];
    int prc = join_path(final_path, sizeof(final_path), host->storage_dir, "state.slmmob");
    if (prc != 0) return prc;
    prc = join_path(tmp_path, sizeof(tmp_path), host->storage_dir, "state.slmmob.tmp");
    if (prc != 0) return prc;

    uint8_t *snap = (uint8_t *)malloc(MOBILE_SNAP_MAX);
    if (!snap) return -ENOMEM;
    size_t n = mobile_host_snapshot_encode(host, snap, MOBILE_SNAP_MAX);
    if (n == 0) {
        free(snap);
        return -EINVAL;
    }
    int fd = open(tmp_path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (fd < 0) {
        int saved = -errno;
        free(snap);
        return saved;
    }
    if (write_all(fd, snap, n) != 0 || fsync(fd) != 0) {
        int saved = errno ? -errno : -EIO;
        close(fd);
        unlink(tmp_path);
        free(snap);
        return saved;
    }
    free(snap);
    close(fd);
    if (rename(tmp_path, final_path) != 0) {
        int saved = errno ? -errno : -EIO;
        unlink(tmp_path);
        return saved;
    }
    (void)fsync_dir_of(final_path);
    return 0;
}

int mobile_host_restore_snapshot(MobileHost *host) {
    if (!host) return -EINVAL;
    char final_path[MOBILE_PATH_MAX];
    int prc = join_path(final_path, sizeof(final_path), host->storage_dir, "state.slmmob");
    if (prc != 0) return prc;
    uint8_t *snap = (uint8_t *)malloc(MOBILE_SNAP_MAX);
    if (!snap) return -ENOMEM;
    size_t n = 0;
    int rrc = read_entire_file(final_path, snap, MOBILE_SNAP_MAX, &n);
    if (rrc != 0) {
        free(snap);
        return rrc;
    }
    uint32_t rc = mobile_host_snapshot_decode(host, snap, n);
    free(snap);
    if (rc != 0u) return map_slime_err_to_errno(rc);
    mobile_host_record_event(host, MOBILE_EV_REQUEST_START, "snapshot", "restore", n);
    return 0;
}

int mobile_host_reopen_offline(MobileHost *host) {
    int rc = mobile_host_restore_snapshot(host);
    if (rc != 0) return rc;
    mobile_set_offline(&host->core, 1u);
    mobile_host_record_event(host, MOBILE_EV_REQUEST_START, "offline", "reopen", 1u);
    return 0;
}

void mobile_host_set_lifecycle(MobileHost *host, uint32_t phase) {
    if (!host) return;
    mobile_set_lifecycle(&host->core, phase);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "lifecycle", "transition", phase);
}

uint32_t mobile_host_get_lifecycle(const MobileHost *host) { return host ? host->core.lifecycle : 0u; }
void mobile_host_set_offline(MobileHost *host, int offline) { if (host) mobile_set_offline(&host->core, offline ? 1u : 0u); }
uint32_t mobile_host_get_offline(const MobileHost *host) { return host ? host->core.offline : 0u; }

void mobile_host_set_battery_pressure(MobileHost *host, uint32_t level) {
    if (!host) return;
    mobile_set_battery_pressure(&host->core, level);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "power", "pressure", level);
}

void mobile_host_on_rotation(MobileHost *host, float width, float height, uint32_t orientation) {
    if (!host) return;
    mobile_on_rotation(&host->core, width, height, orientation);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "layout", "rotate", orientation);
}

void mobile_host_on_device_loss(MobileHost *host) {
    if (!host) return;
    mobile_on_device_loss(&host->core);
    mobile_host_record_event(host, MOBILE_EV_RECORD_GAP, "gpu", "device_loss", host->core.job.processed);
}

uint32_t mobile_host_resume_job_fallback(MobileHost *host) {
    if (!host) return 2u;
    uint32_t rc = mobile_resume_job_fallback(&host->core);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "gpu", "cpu_fallback", rc);
    return rc;
}

uint32_t mobile_host_focus_set(MobileHost *host, uint32_t control_id) {
    return host ? mobile_focus_set(&host->core, control_id) : 0u;
}

uint32_t mobile_host_focus_step(MobileHost *host, int32_t delta) {
    return host ? mobile_focus_step(&host->core, delta) : 0u;
}

uint32_t mobile_host_focus_get(const MobileHost *host) { return host ? host->core.focus_id : 0u; }

void mobile_host_set_tab(MobileHost *host, uint32_t tab) {
    if (host && tab <= 2u) host->core.active_tab = tab;
}

uint32_t mobile_host_get_tab(const MobileHost *host) { return host ? host->core.active_tab : 0u; }

static MobileLayoutBox box_from_rect(MobileRect r) {
    MobileLayoutBox b = { .x = r.x, .y = r.y, .w = r.w, .h = r.h };
    return b;
}

MobileHostLayout mobile_host_compute_layout(
    float width, float height,
    float safe_top, float safe_bottom, float safe_left, float safe_right,
    float keyboard_inset, float font_scale, uint32_t orientation) {
    MobileViewport vp = {
        .width = width, .height = height,
        .safe_top = safe_top, .safe_bottom = safe_bottom,
        .safe_left = safe_left, .safe_right = safe_right,
        .keyboard_inset = keyboard_inset,
        .font_scale = font_scale, .orientation = orientation,
    };
    MobileLayout l = mobile_compute_layout(vp);
    MobileHostLayout out = {
        .header = box_from_rect(l.header),
        .tab_notes = box_from_rect(l.tab_notes),
        .tab_compute = box_from_rect(l.tab_compute),
        .tab_game = box_from_rect(l.tab_game),
        .editor = box_from_rect(l.editor),
        .save_btn = box_from_rect(l.save_btn),
        .undo_btn = box_from_rect(l.undo_btn),
        .redo_btn = box_from_rect(l.redo_btn),
        .compute_canvas = box_from_rect(l.compute_canvas),
        .run_job_btn = box_from_rect(l.run_job_btn),
        .cancel_job_btn = box_from_rect(l.cancel_job_btn),
        .cap_btn = box_from_rect(l.cap_btn),
        .content_bottom = l.content_bottom,
        .min_target_pt = l.min_target_pt,
        .orientation = l.orientation,
    };
    return out;
}

static MobileRect rect_from_box(MobileLayoutBox b) {
    MobileRect r = { .x = b.x, .y = b.y, .w = b.w, .h = b.h };
    return r;
}

uint32_t mobile_host_hit_test(const MobileHostLayout *layout, uint32_t active_tab, float x, float y) {
    if (!layout) return 0u;
    MobileLayout l = {
        .header = rect_from_box(layout->header),
        .tab_notes = rect_from_box(layout->tab_notes),
        .tab_compute = rect_from_box(layout->tab_compute),
        .tab_game = rect_from_box(layout->tab_game),
        .editor = rect_from_box(layout->editor),
        .save_btn = rect_from_box(layout->save_btn),
        .undo_btn = rect_from_box(layout->undo_btn),
        .redo_btn = rect_from_box(layout->redo_btn),
        .compute_canvas = rect_from_box(layout->compute_canvas),
        .run_job_btn = rect_from_box(layout->run_job_btn),
        .cancel_job_btn = rect_from_box(layout->cancel_job_btn),
        .cap_btn = rect_from_box(layout->cap_btn),
        .content_bottom = layout->content_bottom,
        .min_target_pt = layout->min_target_pt,
        .orientation = layout->orientation,
    };
    return mobile_hit_test(l, active_tab, x, y);
}

uint32_t mobile_host_a11y_role(
    const MobileHost *host,
    const MobileHostLayout *layout,
    uint32_t control_id,
    uint32_t *out_focused,
    uint32_t *out_enabled,
    MobileLayoutBox *out_box) {
    if (!host || !layout) return 0u;
    MobileLayout l = {
        .header = rect_from_box(layout->header),
        .tab_notes = rect_from_box(layout->tab_notes),
        .tab_compute = rect_from_box(layout->tab_compute),
        .tab_game = rect_from_box(layout->tab_game),
        .editor = rect_from_box(layout->editor),
        .save_btn = rect_from_box(layout->save_btn),
        .undo_btn = rect_from_box(layout->undo_btn),
        .redo_btn = rect_from_box(layout->redo_btn),
        .compute_canvas = rect_from_box(layout->compute_canvas),
        .run_job_btn = rect_from_box(layout->run_job_btn),
        .cancel_job_btn = rect_from_box(layout->cancel_job_btn),
        .cap_btn = rect_from_box(layout->cap_btn),
        .content_bottom = layout->content_bottom,
        .min_target_pt = layout->min_target_pt,
        .orientation = layout->orientation,
    };
    MobileA11yInfo info = mobile_a11y_info(&host->core, l, control_id);
    if (out_focused) *out_focused = info.focused;
    if (out_enabled) *out_enabled = info.enabled;
    if (out_box) *out_box = box_from_rect(info.bounds);
    return info.role;
}

uint32_t mobile_host_job_start(
    MobileHost *host, uint32_t total_points, uint32_t chunk_size,
    uint32_t qx, uint32_t qy, uint32_t qr) {
    if (!host) return 2u;
    uint32_t rc = mobile_job_start(&host->core, total_points, chunk_size, qx, qy, qr);
    mobile_host_record_event(host, MOBILE_EV_REQUEST_START, "job", "start", rc);
    return rc;
}

uint32_t mobile_host_job_step(MobileHost *host, const MobileHostPoint *points, size_t count) {
    if (!host || !points || count == 0) return 0u;
    MobilePoint *tmp = (MobilePoint *)malloc(count * sizeof(MobilePoint));
    if (!tmp) return 0u;
    for (size_t i = 0; i < count; i++) {
        tmp[i].id = points[i].id;
        tmp[i].x = points[i].x;
        tmp[i].y = points[i].y;
        tmp[i].capacity = points[i].capacity;
        tmp[i].closed = points[i].closed;
    }
    SlimeSlice_MobilePoint s = { .ptr = tmp, .len = count };
    uint32_t stepped = mobile_job_step(&host->core, s);
    free(tmp);
    return stepped;
}

void mobile_host_job_cancel(MobileHost *host) {
    if (!host) return;
    mobile_job_cancel(&host->core);
    mobile_host_record_event(host, MOBILE_EV_CANCEL, "job", "cancel", host->core.job.processed);
}

MobileHostJobSummary mobile_host_job_summary(const MobileHost *host) {
    MobileHostJobSummary s = { 0 };
    if (!host) return s;
    s.phase = host->core.job.phase;
    s.backend_mode = host->core.job.backend_mode;
    s.processed = host->core.job.processed;
    s.total_points = host->core.job.total_points;
    s.active_chunk_size = host->core.job.active_chunk_size;
    s.eligible_count = host->core.job.eligible_count;
    s.best_id = host->core.job.best_id;
    s.best_distance = host->core.job.best_distance;
    s.device_loss_count = host->core.job.device_loss_count;
    s.rotation_count = host->core.job.rotation_count;
    return s;
}

uint32_t mobile_host_game_step(MobileHost *host, float touch_x_norm, uint32_t dt_ms) {
    return host ? mobile_game_step(&host->core, touch_x_norm, dt_ms) : 0u;
}

MobileHostGameSummary mobile_host_game_summary(const MobileHost *host) {
    MobileHostGameSummary s = { 0 };
    if (!host) return s;
    s.paddle_x = host->core.game.paddle_x;
    s.ball_x = host->core.game.ball_x;
    s.ball_y = host->core.game.ball_y;
    s.ball_vx = host->core.game.ball_vx;
    s.ball_vy = host->core.game.ball_vy;
    s.score = host->core.game.score;
    s.lives = host->core.game.lives;
    s.ticks = host->core.game.ticks;
    s.paused = host->core.game.paused;
    s.game_over = host->core.game.game_over;
    return s;
}

uint32_t mobile_host_cap_request(MobileHost *host, uint32_t cap_id) {
    if (!host || cap_id >= 6u) return MOBILE_CAP_UNAVAILABLE;
    uint32_t status = MOBILE_CAP_DENIED;
    if (host->cbs.request_capability) {
        status = host->cbs.request_capability(host->cbs.ctx, cap_id);
    }
    mobile_cap_set(&host->core, cap_id, status);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "cap", "request", ((uint64_t)cap_id << 8) | status);
    return status;
}

uint32_t mobile_host_cap_set(MobileHost *host, uint32_t cap_id, uint32_t status) {
    return host ? mobile_cap_set(&host->core, cap_id, status) : 2u;
}

uint32_t mobile_host_cap_get(const MobileHost *host, uint32_t cap_id) {
    return host ? mobile_cap_get(&host->core, cap_id) : MOBILE_CAP_UNAVAILABLE;
}

int mobile_host_schedule_bg(MobileHost *host, uint32_t delay_secs, uint32_t requires_charging) {
    if (!host) return -EINVAL;
    if (mobile_cap_require(&host->core, MOBILE_CAP_BACKGROUND_WORK) != 0u) return -EACCES;
    if (!host->cbs.schedule_bg_work) return -ENOSYS;
    int rc = host->cbs.schedule_bg_work(host->cbs.ctx, delay_secs, requires_charging);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "bg", "schedule", (uint64_t)rc);
    return rc;
}

int mobile_host_notify(MobileHost *host, const char *title, const char *body) {
    if (!host) return -EINVAL;
    if (mobile_cap_require(&host->core, MOBILE_CAP_NOTIFICATIONS) != 0u) return -EACCES;
    if (!host->cbs.post_notification) return -ENOSYS;
    int rc = host->cbs.post_notification(host->cbs.ctx, title, body);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "notify", "post", (uint64_t)rc);
    return rc;
}

int mobile_host_camera_snap(MobileHost *host, char *out_ref, size_t out_cap) {
    if (!host || !out_ref || out_cap == 0) return -EINVAL;
    if (mobile_cap_require(&host->core, MOBILE_CAP_CAMERA) != 0u) return -EACCES;
    if (!host->cbs.capture_camera) return -ENOSYS;
    int rc = host->cbs.capture_camera(host->cbs.ctx, out_ref, out_cap);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "camera", "snap", (uint64_t)rc);
    return rc;
}

int mobile_host_location_read(MobileHost *host, double *out_lat, double *out_lon) {
    if (!host || !out_lat || !out_lon) return -EINVAL;
    if (mobile_cap_require(&host->core, MOBILE_CAP_LOCATION) != 0u) return -EACCES;
    if (!host->cbs.read_location) return -ENOSYS;
    int rc = host->cbs.read_location(host->cbs.ctx, out_lat, out_lon);
    mobile_host_record_event(host, MOBILE_EV_CAP_CALL, "location", "read", (uint64_t)rc);
    return rc;
}

static int write_slimerun_internal(
    const char *out_path,
    const char *platform_name,
    const char *incomplete_reason,
    const MobileTraceEvent *events,
    size_t count,
    uint64_t dropped_events,
    uint64_t first_dropped_seq,
    uint64_t last_dropped_seq) {
    if (!out_path) return -EINVAL;
    char tmp_path[MOBILE_PATH_MAX];
    int prc = append_suffix(tmp_path, sizeof(tmp_path), out_path, ".tmp");
    if (prc != 0) return prc;

    char hdr[1280];
    StrBuf hsb = { .buf = hdr, .cap = sizeof(hdr), .len = 0, .overflow = 0 };
    sb_append_str(&hsb, "{\"format_version\":2,\"compiler_version\":\"0.1.0\",\"source_sha256\":\"\","
        "\"package_sha256\":\"\",\"build_options\":\"mobile-");
    sb_append_json_esc(&hsb, platform_name ? platform_name : "mobile");
    sb_append_str(&hsb, "\",\"capability_grants\":[\"files\",\"keyboard\"],"
        "\"schema_id\":\"mobile_host_v1\",\"schema_version\":1,\"provider_id\":\"mobile_");
    sb_append_json_esc(&hsb, platform_name ? platform_name : "mobile");
    sb_append_str(&hsb, "_v1\",\"abi_version\":\"1.0.0\",\"handler_fn\":\"mobile_host_event\","
        "\"seed\":0,\"fidelity\":\"exact\","
        "\"handle_abi\":\"u64((generation_u32 << 32) | slot_u32)\","
        "\"policy\":{},\"redacted_fields\":[],\"dropped_events\":");
    sb_append_u64(&hsb, dropped_events);
    sb_append_str(&hsb, ",\"dropped_bytes\":0,\"excluded_requests\":0,"
        "\"complete\":false,\"incomplete_reason\":\"");
    sb_append_json_esc(&hsb, incomplete_reason ? incomplete_reason : "crash");
    sb_append_str(&hsb, "\",\"readonly_digests\":{}");
    if (dropped_events > 0) {
        sb_append_str(&hsb, ",\"uncovered_head\":{\"first_seq\":");
        sb_append_u64(&hsb, first_dropped_seq);
        sb_append_str(&hsb, ",\"last_seq\":");
        sb_append_u64(&hsb, last_dropped_seq);
        sb_append_str(&hsb, ",\"dropped_events\":");
        sb_append_u64(&hsb, dropped_events);
        sb_append_str(&hsb, ",\"dropped_bytes\":0,\"reason\":\"ring_wrap\"}");
    }
    sb_append_str(&hsb, ",\"capture_tier\":\"flight_history\"}");
    if (hsb.overflow) return -ENOMEM;

    int fd = open(tmp_path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (fd < 0) return -errno;

    uint8_t prefix[20];
    memcpy(prefix, "SLMRUN02", 8);
    put_u32_le(prefix + 8, (uint32_t)hsb.len);
    put_u64_le(prefix + 12, mobile_host_fnv1a64((const uint8_t *)hdr, hsb.len));
    if (write_all(fd, prefix, sizeof(prefix)) != 0 ||
        write_all(fd, (const uint8_t *)hdr, hsb.len) != 0) {
        int saved = errno ? -errno : -EIO;
        close(fd);
        unlink(tmp_path);
        return saved;
    }

    for (size_t i = 0; i < count; i++) {
        const MobileTraceEvent *ev = &events[i];
        char body[768];
        StrBuf bsb = { .buf = body, .cap = sizeof(body), .len = 0, .overflow = 0 };
        sb_append_str(&bsb, "{\"seq\":");
        sb_append_u64(&bsb, ev->seq);
        sb_append_str(&bsb, ",\"kind\":");
        sb_append_u64(&bsb, ev->kind);
        sb_append_str(&bsb, ",\"kind_name\":\"");
        sb_append_str(&bsb, event_kind_name(ev->kind));
        sb_append_str(&bsb, "\",\"task_id\":");
        sb_append_u64(&bsb, ev->task_id);
        sb_append_str(&bsb, ",\"request_id\":\"");
        sb_append_json_esc(&bsb, ev->request_id);
        sb_append_str(&bsb, "\",\"handle\":null,\"monotonic_ns\":");
        sb_append_u64(&bsb, ev->monotonic_ns);
        sb_append_str(&bsb, ",\"span\":null,\"callers\":[],\"payload\":{\"label\":\"");
        sb_append_json_esc(&bsb, ev->label);
        sb_append_str(&bsb, "\",\"code\":");
        sb_append_u64(&bsb, ev->code);
        sb_append_str(&bsb, "}}");
        if (bsb.overflow) {
            close(fd);
            unlink(tmp_path);
            return -ENOMEM;
        }
        uint8_t cbuf[778];
        put_u64_le(cbuf, ev->seq);
        put_u16_le(cbuf + 8, ev->kind);
        memcpy(cbuf + 10, body, bsb.len);
        uint64_t csum = mobile_host_fnv1a64(cbuf, 10u + bsb.len);

        uint8_t fhdr[22];
        put_u32_le(fhdr, (uint32_t)bsb.len);
        put_u64_le(fhdr + 4, ev->seq);
        put_u16_le(fhdr + 12, ev->kind);
        put_u64_le(fhdr + 14, csum);
        if (write_all(fd, fhdr, sizeof(fhdr)) != 0 ||
            write_all(fd, (const uint8_t *)body, bsb.len) != 0) {
            int saved = errno ? -errno : -EIO;
            close(fd);
            unlink(tmp_path);
            return saved;
        }
    }

    (void)fsync(fd);
    close(fd);
    if (rename(tmp_path, out_path) != 0) {
        int saved = errno ? -errno : -EIO;
        unlink(tmp_path);
        return saved;
    }
    (void)fsync_dir_of(out_path);
    return 0;
}

int mobile_slimerun_write_file(
    const char *out_path,
    const char *platform_name,
    const char *incomplete_reason,
    const MobileTraceEvent *events,
    size_t count,
    uint64_t dropped_events) {
    uint64_t first = dropped_events > 0 ? 1u : 0u;
    uint64_t last = dropped_events;
    return write_slimerun_internal(
        out_path, platform_name, incomplete_reason,
        events, count, dropped_events, first, last);
}

static int export_crash_core(MobileHost *host, const char *reason, const char *out_path, int allow_callback) {
    if (!host || !out_path) return -EINVAL;
    int expected = 0;
    if (!atomic_compare_exchange_strong(&host->exporting_crash, &expected, 1)) {
        return -EBUSY;
    }
    if (allow_callback) {
        mobile_host_record_event(host, MOBILE_EV_RECORD_GAP, "crash", reason ? reason : "fatal", 1u);
    }
    MobileTraceEvent ordered[MOBILE_RING_CAP];
    uint32_t count = host->event_count;
    uint32_t start = (count == MOBILE_RING_CAP) ? host->event_head : 0u;
    for (uint32_t i = 0; i < count; i++) {
        ordered[i] = host->ring[(start + i) % MOBILE_RING_CAP];
    }
    int rc = write_slimerun_internal(
        out_path, host->platform_name, reason ? reason : "crash",
        ordered, count, host->dropped_events, host->first_dropped_seq, host->last_dropped_seq);
    atomic_store(&host->exporting_crash, 0);
    if (rc == 0 && allow_callback && host->cbs.on_crash_exported) {
        host->cbs.on_crash_exported(host->cbs.ctx, out_path, count);
    }
    return rc;
}

int mobile_host_export_crash_replay(MobileHost *host, const char *reason, const char *out_path) {
    return export_crash_core(host, reason, out_path, 1);
}

int mobile_host_export_crash_replay_signal_safe(MobileHost *host, const char *reason, const char *out_path) {
    return export_crash_core(host, reason, out_path, 0);
}

uint64_t mobile_host_trace_count(const MobileHost *host) {
    return host ? (uint64_t)host->event_count : 0u;
}
