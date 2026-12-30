/*
 * Slime Desktop v1 C11 runtime (`runtime/slime-rt-desktop/slime_desktop_v1.c`).
 *
 * Separate TU linked ONLY when a program uses `Desktop` or `--window`, so
 * non-window binaries gain zero bytes.
 *
 * Build modes:
 *   - Core only (no defines): Denied, Headless, and Replay providers + pure
 *     software RGBA8888 rasterizer + SLMD binary recording/replay.
 *   - `-DSLIME_HAS_SDL3`: adds real SDL3 Wayland/X11/Cocoa/Win32 windows,
 *     blocking event wait, refresh-rate frame pacing, clipboard, scoped file
 *     picker dialogs, GPU renderer with automatic software fallback, and
 *     pixel readback.
 *   - `-DSLIME_HAS_SDL3_TTF`: adds HarfBuzz/FreeType shaped text with RTL,
 *     CJK, French, and color emoji fallback, crisp at 100%/150%/200% scale.
 */
#if !defined(_POSIX_C_SOURCE) && !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_desktop_v1.h"
#if defined(SLIME_HAS_A11Y)
#include "slime_a11y_v1.h"
#endif
#if defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
#include "slime_menu_macos.h"
#endif

#include <errno.h>
#include <limits.h>
#include <math.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <fcntl.h>
#include <io.h>
#include <process.h>
#include <sys/stat.h>
typedef int slime_fd_t;
#define SLIME_CLOSE _close
#define SLIME_FSYNC _commit
#define SLIME_WRITE _write
#define SLIME_OPEN _open
#define SLIME_UNLINK _unlink
#define SLIME_GETPID _getpid
#define SLIME_O_CREATE (_O_WRONLY | _O_CREAT | _O_EXCL | _O_BINARY)
#else
#include <time.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/types.h>
typedef int slime_fd_t;
#define SLIME_CLOSE close
#define SLIME_FSYNC fsync
#define SLIME_WRITE write
#define SLIME_OPEN open
#define SLIME_UNLINK unlink
#define SLIME_GETPID getpid
#define SLIME_O_CREATE (O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC)
#endif

#if defined(SLIME_HAS_SDL3)
#include <SDL3/SDL.h>
#endif
#if defined(SLIME_HAS_SDL3_TTF)
#include <SDL3_ttf/SDL_ttf.h>
#endif

#define MAX_WINDOWS   8u
#define MAX_FILES     16u
#define MAX_IMAGES    64u
#define MAX_CLIPS     16u
#define MAX_FONTS     16u
#define MAX_REC_BYTES (16u * 1024u * 1024u)

typedef struct {
    int32_t x, y, w, h;
} clip_rect_t;

typedef struct {
    uint32_t gen;
    int      alive;
    uint32_t w, h;
    uint8_t *rgba;
#if defined(SLIME_HAS_SDL3)
    SDL_Texture *tex;
#endif
} img_slot_t;

typedef struct {
    uint32_t gen;
    int      alive;
    char    *path;       /* set for real OS-picked file ONLY */
    uint8_t *mem;        /* set for replay file ONLY */
    size_t   mem_len;
    size_t   mem_cap;
    int      is_save;
    char    *name;       /* full UTF-8 display basename */
    /* Atomic save staging: writes go to a sibling file (or pending memory for
     * replay) and become visible only after a successful close/finalize. */
    int             save_started;
    int             save_failed;
    slime_io_err_t  save_error;
    slime_fd_t      fd;
    char           *tmp_path;
    uint8_t        *pending;
    size_t          pending_len;
    size_t          pending_cap;
} file_slot_t;

typedef struct {
    uint32_t    gen;
    int         alive;
    uint32_t    logical_w, logical_h;
    uint32_t    pixel_w, pixel_h;
    float       scale;
    float       refresh_hz;
    int         flags;
    int         software;
    uint64_t    last_frame_ns;
    uint64_t    next_frame_ns;
    uint8_t    *fb;          /* software RGBA8888 (headless/replay or fallback) */
    size_t      fb_cap;
    clip_rect_t clips[MAX_CLIPS];
    uint32_t    clip_depth;
    img_slot_t  images[MAX_IMAGES];
    slime_desktop_stats_t stats;
#if defined(SLIME_HAS_SDL3)
    SDL_Window   *sdl_win;
    SDL_Renderer *sdl_ren;
    SDL_Surface  *sdl_surf;
    int           owns_surf;
#endif
#if defined(SLIME_HAS_A11Y)
    slime_a11y_v1_t *a11y;
#endif
} win_slot_t;

#if defined(SLIME_HAS_SDL3_TTF)
typedef struct {
    int       phys_px_q;  /* round(font_px * scale * 2) */
    int       rtl;
    TTF_Font *primary;
    TTF_Font *fb_arabic;
    TTF_Font *fb_cjk;
    TTF_Font *fb_emoji;
} font_entry_t;
#endif

struct slime_desktop_v1 {
    slime_desktop_backend_t kind;
    uint32_t options;
    int      recording;
    uint8_t *rec_buf;
    size_t   rec_len;
    size_t   rec_cap;

    slime_desktop_event_t *queue;
    size_t   q_head;
    size_t   q_len;
    size_t   q_cap;

    char    *clipboard;
    size_t   clipboard_len;
    char    *replay_open_name;
    uint8_t *replay_open_data;
    size_t   replay_open_len;
    int      has_replay_open;

    char    *replay_save_name;
    uint8_t *replay_save_data;
    size_t   replay_save_len;
    int      has_replay_save;
    uint64_t tmp_seq;

    uint8_t *font_mem;
    size_t   font_mem_len;

    win_slot_t  wins[MAX_WINDOWS];
    file_slot_t files[MAX_FILES];
#if defined(SLIME_HAS_SDL3)
    int sdl_ready;
#endif
#if defined(SLIME_HAS_SDL3_TTF)
    int          ttf_ready;
    font_entry_t fonts[MAX_FONTS];
    size_t       font_count;
#endif
#if defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
    int          owns_macos_menu;
#endif
};

/* ---------- Clock & handle helpers ---------- */

static uint64_t mono_now_ns(void) {
#if defined(_WIN32)
    static LARGE_INTEGER freq;
    LARGE_INTEGER now;
    if (freq.QuadPart == 0) QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&now);
    return (uint64_t)((double)now.QuadPart * 1e9 / (double)freq.QuadPart);
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
#endif
}

static void sleep_until_ns(uint64_t target_ns) {
    uint64_t now = mono_now_ns();
    if (now >= target_ns) return;
    uint64_t delta = target_ns - now;
#if defined(_WIN32)
    DWORD ms = (DWORD)(delta / 1000000ull);
    if (ms > 0) Sleep(ms);
#else
    struct timespec req;
    req.tv_sec = (time_t)(delta / 1000000000ull);
    req.tv_nsec = (long)(delta % 1000000000ull);
    nanosleep(&req, NULL);
#endif
}

static uint64_t make_handle(uint32_t slot_zero_based, uint32_t gen) {
    return ((uint64_t)gen << 32) | (uint64_t)(slot_zero_based + 1u);
}

static win_slot_t *get_win(slime_desktop_v1_t *ctx, uint64_t h) {
    if (!ctx || h == 0) return NULL;
    uint32_t slot = (uint32_t)(h & 0xFFFFFFFFu);
    uint32_t gen = (uint32_t)(h >> 32);
    if (slot == 0 || slot > MAX_WINDOWS) return NULL;
    win_slot_t *w = &ctx->wins[slot - 1u];
    return (w->alive && w->gen == gen) ? w : NULL;
}

static file_slot_t *get_file(slime_desktop_v1_t *ctx, uint64_t h) {
    if (!ctx || h == 0) return NULL;
    uint32_t slot = (uint32_t)(h & 0xFFFFFFFFu);
    uint32_t gen = (uint32_t)(h >> 32);
    if (slot == 0 || slot > MAX_FILES) return NULL;
    file_slot_t *f = &ctx->files[slot - 1u];
    return (f->alive && f->gen == gen) ? f : NULL;
}

static img_slot_t *get_img(win_slot_t *w, uint64_t h) {
    if (!w || h == 0) return NULL;
    uint32_t slot = (uint32_t)(h & 0xFFFFFFFFu);
    uint32_t gen = (uint32_t)(h >> 32);
    if (slot == 0 || slot > MAX_IMAGES) return NULL;
    img_slot_t *im = &w->images[slot - 1u];
    return (im->alive && im->gen == gen) ? im : NULL;
}

static uint32_t fnv1a_32(const uint8_t *p, size_t n) {
    uint32_t h = 2166136261u;
    for (size_t i = 0; i < n; i++) {
        h ^= p[i];
        h *= 16777619u;
    }
    return h;
}

#if defined(SLIME_HAS_SDL3)
static void copy_str(char *dst, size_t cap, const char *src, size_t len) {
    if (!dst || cap == 0) return;
    if (!src) { dst[0] = '\0'; return; }
    if (len >= cap) len = cap - 1u;
    memcpy(dst, src, len);
    dst[len] = '\0';
}
#endif

static char *dup_cstr(const char *s) {
    if (!s) return NULL;
    size_t n = strlen(s);
    char *out = (char *)malloc(n + 1u);
    if (!out) return NULL;
    memcpy(out, s, n + 1u);
    return out;
}

/* Complete RFC 3629 UTF-8 validation: no overlongs, surrogates, out-of-range
 * scalars, stray continuation or truncated trailing sequences. */
static int utf8_valid(const uint8_t *s, size_t n) {
    size_t i = 0u;
    while (i < n) {
        uint8_t b0 = s[i];
        if (b0 < 0x80u) { i++; continue; }
        if (b0 >= 0xC2u && b0 <= 0xDFu) {
            if (i + 1u >= n) return 0;
            uint8_t b1 = s[i + 1u];
            if ((b1 & 0xC0u) != 0x80u) return 0;
            i += 2u;
            continue;
        }
        if (b0 >= 0xE0u && b0 <= 0xEFu) {
            if (i + 2u >= n) return 0;
            uint8_t b1 = s[i + 1u], b2 = s[i + 2u];
            if ((b1 & 0xC0u) != 0x80u || (b2 & 0xC0u) != 0x80u) return 0;
            uint32_t cp = ((uint32_t)(b0 & 0x0Fu) << 12u) |
                          ((uint32_t)(b1 & 0x3Fu) << 6u) | (uint32_t)(b2 & 0x3Fu);
            if (cp < 0x800u || (cp >= 0xD800u && cp <= 0xDFFFu)) return 0;
            i += 3u;
            continue;
        }
        if (b0 >= 0xF0u && b0 <= 0xF4u) {
            if (i + 3u >= n) return 0;
            uint8_t b1 = s[i + 1u], b2 = s[i + 2u], b3 = s[i + 3u];
            if ((b1 & 0xC0u) != 0x80u || (b2 & 0xC0u) != 0x80u || (b3 & 0xC0u) != 0x80u) return 0;
            uint32_t cp = ((uint32_t)(b0 & 0x07u) << 18u) |
                          ((uint32_t)(b1 & 0x3Fu) << 12u) |
                          ((uint32_t)(b2 & 0x3Fu) << 6u) | (uint32_t)(b3 & 0x3Fu);
            if (cp < 0x10000u || cp > 0x10FFFFu) return 0;
            i += 4u;
            continue;
        }
        return 0;
    }
    return 1;
}

/* Copy at most cap-1 bytes without splitting a trailing UTF-8 scalar. */
static size_t copy_str_utf8(char *dst, size_t cap, const char *src, size_t len) {
    if (!dst || cap == 0) return 0u;
    if (!src) { dst[0] = '\0'; return 0u; }
    size_t n = len < cap - 1u ? len : cap - 1u;
    if (n < len && (((uint8_t)src[n]) & 0xC0u) == 0x80u) {
        size_t start = n;
        while (start > 0u && (((uint8_t)src[start]) & 0xC0u) == 0x80u) start--;
        n = start;
    }
    memcpy(dst, src, n);
    dst[n] = '\0';
    return n;
}

static slime_io_err_t errno_to_io(int e) {
    switch (e) {
        case ENOSPC: return SLIME_IO_ERR_NO_SPACE;
        case EACCES:
        case EPERM: return SLIME_IO_ERR_PERMISSION_DENIED;
        case ENOENT: return SLIME_IO_ERR_NOT_FOUND;
        case EEXIST: return SLIME_IO_ERR_ALREADY_EXISTS;
        case EROFS: return SLIME_IO_ERR_PERMISSION_DENIED;
        default: return SLIME_IO_ERR_IO;
    }
}

#if defined(SLIME_DESKTOP_TEST_HOOKS)
static void test_hook_crash(const char *stage) {
    const char *spec = getenv("SLIME_DESKTOP_TEST_CRASH_AT");
    if (!spec) return;
    if (strcmp(spec, stage) == 0) {
#if defined(_WIN32)
        _exit(137);
#else
        raise(SIGKILL);
#endif
    }
}
static size_t test_hook_write_chunk(void) {
    const char *spec = getenv("SLIME_DESKTOP_TEST_WRITE_CHUNK");
    if (!spec || !spec[0]) return 0u;
    long v = strtol(spec, NULL, 10);
    return v > 0 ? (size_t)v : 0u;
}
#endif

