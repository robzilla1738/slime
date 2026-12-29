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

/* ---------- Recording & Replay Queue ---------- */

static int rec_append(slime_desktop_v1_t *ctx, const uint8_t *data, size_t n) {
    if (!ctx->recording) return 0;
    if (n > MAX_REC_BYTES || ctx->rec_len > MAX_REC_BYTES - n) return -1;
    if (ctx->rec_len + n > ctx->rec_cap) {
        size_t nc = ctx->rec_cap ? ctx->rec_cap * 2u : 4096u;
        while (nc < ctx->rec_len + n) nc *= 2u;
        uint8_t *nb = (uint8_t *)realloc(ctx->rec_buf, nc);
        if (!nb) return -1;
        ctx->rec_buf = nb;
        ctx->rec_cap = nc;
    }
    memcpy(ctx->rec_buf + ctx->rec_len, data, n);
    ctx->rec_len += n;
    return 0;
}

static void record_event_if_on(slime_desktop_v1_t *ctx, const slime_desktop_event_t *ev) {
    if (!ctx->recording || !ev || ev->kind == SLIME_DESKTOP_EV_NONE) return;
    (void)rec_append(ctx, (const uint8_t *)ev, sizeof(*ev));
}

static int queue_push(slime_desktop_v1_t *ctx, const slime_desktop_event_t *ev) {
    if (ctx->q_len == ctx->q_cap) {
        size_t nc = ctx->q_cap ? ctx->q_cap * 2u : 64u;
        slime_desktop_event_t *nq = (slime_desktop_event_t *)calloc(nc, sizeof(*nq));
        if (!nq) return -1;
        for (size_t i = 0; i < ctx->q_len; i++) {
            nq[i] = ctx->queue[(ctx->q_head + i) % ctx->q_cap];
        }
        free(ctx->queue);
        ctx->queue = nq;
        ctx->q_head = 0;
        ctx->q_cap = nc;
    }
    ctx->queue[(ctx->q_head + ctx->q_len) % ctx->q_cap] = *ev;
    ctx->q_len++;
    return 0;
}

static int queue_pop(slime_desktop_v1_t *ctx, slime_desktop_event_t *out) {
    if (ctx->q_len == 0) return 0;
    *out = ctx->queue[ctx->q_head];
    ctx->q_head = (ctx->q_head + 1u) % ctx->q_cap;
    ctx->q_len--;
    return 1;
}

/* ---------- Pure C11 software rasterizer (Headless/Replay & fallback) ---------- */

static int ensure_fb(win_slot_t *w) {
    size_t need = (size_t)w->pixel_w * (size_t)w->pixel_h * 4u;
    if (need == 0) return 0;
    if (need > w->fb_cap) {
        uint8_t *nb = (uint8_t *)realloc(w->fb, need);
        if (!nb) return -1;
        w->fb = nb;
        w->fb_cap = need;
        memset(w->fb, 0, need);
    }
    return 0;
}

static clip_rect_t cur_clip(const win_slot_t *w) {
    clip_rect_t full = {0, 0, (int32_t)w->pixel_w, (int32_t)w->pixel_h};
    if (w->clip_depth == 0) return full;
    return w->clips[w->clip_depth - 1u];
}

static void sw_blend_px(win_slot_t *w, int32_t x, int32_t y, slime_rgba_t c, clip_rect_t cl) {
    if (x < cl.x || y < cl.y || x >= cl.x + cl.w || y >= cl.y + cl.h) return;
    if (x < 0 || y < 0 || (uint32_t)x >= w->pixel_w || (uint32_t)y >= w->pixel_h) return;
    uint8_t *p = w->fb + ((size_t)y * (size_t)w->pixel_w + (size_t)x) * 4u;
    if (c.a == 255u) {
        p[0] = c.r; p[1] = c.g; p[2] = c.b; p[3] = 255u;
    } else if (c.a > 0u) {
        uint32_t a = c.a, ia = 255u - a;
        p[0] = (uint8_t)((c.r * a + p[0] * ia + 127u) / 255u);
        p[1] = (uint8_t)((c.g * a + p[1] * ia + 127u) / 255u);
        p[2] = (uint8_t)((c.b * a + p[2] * ia + 127u) / 255u);
        p[3] = (uint8_t)(a + (p[3] * ia + 127u) / 255u);
    }
}

static void sw_fill_rect(win_slot_t *w, float x, float y, float rw, float rh, float rad, slime_rgba_t c) {
    if (ensure_fb(w) != 0) return;
    float s = w->scale;
    float px = x * s, py = y * s, pw = rw * s, ph = rh * s, pr = rad * s;
    if (pr < 0.0f) pr = 0.0f;
    if (pr > pw * 0.5f) pr = pw * 0.5f;
    if (pr > ph * 0.5f) pr = ph * 0.5f;
    clip_rect_t cl = cur_clip(w);
    int32_t x0 = (int32_t)floorf(px), y0 = (int32_t)floorf(py);
    int32_t x1 = (int32_t)ceilf(px + pw), y1 = (int32_t)ceilf(py + ph);
    if (x0 < cl.x) x0 = cl.x;
    if (y0 < cl.y) y0 = cl.y;
    if (x1 > cl.x + cl.w) x1 = cl.x + cl.w;
    if (y1 > cl.y + cl.h) y1 = cl.y + cl.h;
    for (int32_t yy = y0; yy < y1; yy++) {
        for (int32_t xx = x0; xx < x1; xx++) {
            if (pr > 0.0f) {
                float cx = (float)xx + 0.5f, cy = (float)yy + 0.5f;
                float qx = fabsf(cx - (px + pw * 0.5f)) - (pw * 0.5f - pr);
                float qy = fabsf(cy - (py + ph * 0.5f)) - (ph * 0.5f - pr);
                float ox = qx > 0.0f ? qx : 0.0f;
                float oy = qy > 0.0f ? qy : 0.0f;
                if (ox * ox + oy * oy > pr * pr) continue;
            }
            sw_blend_px(w, xx, yy, c, cl);
        }
    }
}

static void sw_fill_circle(win_slot_t *w, float cx, float cy, float r, slime_rgba_t c) {
    if (ensure_fb(w) != 0) return;
    float s = w->scale;
    float pcx = cx * s, pcy = cy * s, pr = r * s;
    clip_rect_t cl = cur_clip(w);
    int32_t x0 = (int32_t)floorf(pcx - pr), x1 = (int32_t)ceilf(pcx + pr);
    int32_t y0 = (int32_t)floorf(pcy - pr), y1 = (int32_t)ceilf(pcy + pr);
    float r2 = pr * pr;
    for (int32_t y = y0; y <= y1; y++) {
        for (int32_t x = x0; x <= x1; x++) {
            float dx = (float)x + 0.5f - pcx, dy = (float)y + 0.5f - pcy;
            if (dx * dx + dy * dy <= r2) sw_blend_px(w, x, y, c, cl);
        }
    }
}

static void sw_fill_tri(win_slot_t *w, float x0, float y0, float x1, float y1, float x2, float y2, slime_rgba_t c) {
    if (ensure_fb(w) != 0) return;
    float s = w->scale;
    x0 *= s; y0 *= s; x1 *= s; y1 *= s; x2 *= s; y2 *= s;
    float minx = x0 < x1 ? x0 : x1; if (x2 < minx) minx = x2;
    float maxx = x0 > x1 ? x0 : x1; if (x2 > maxx) maxx = x2;
    float miny = y0 < y1 ? y0 : y1; if (y2 < miny) miny = y2;
    float maxy = y0 > y1 ? y0 : y1; if (y2 > maxy) maxy = y2;
    float area = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
    if (fabsf(area) < 1e-5f) return;
    clip_rect_t cl = cur_clip(w);
    for (int32_t y = (int32_t)floorf(miny); y <= (int32_t)ceilf(maxy); y++) {
        for (int32_t x = (int32_t)floorf(minx); x <= (int32_t)ceilf(maxx); x++) {
            float px = (float)x + 0.5f, py = (float)y + 0.5f;
            float e0 = (x1 - x0) * (py - y0) - (y1 - y0) * (px - x0);
            float e1 = (x2 - x1) * (py - y1) - (y2 - y1) * (px - x1);
            float e2 = (x0 - x2) * (py - y2) - (y0 - y2) * (px - x2);
            if ((area > 0 && e0 >= 0 && e1 >= 0 && e2 >= 0) ||
                (area < 0 && e0 <= 0 && e1 <= 0 && e2 <= 0)) {
                sw_blend_px(w, x, y, c, cl);
            }
        }
    }
}

/* ---------- SDL3 / SDL3_ttf helpers ---------- */

#if defined(SLIME_HAS_SDL3_TTF)
static int has_rtl_codepoint(const char *s, size_t n) {
    for (size_t i = 0; i + 1 < n; i++) {
        uint8_t b0 = (uint8_t)s[i], b1 = (uint8_t)s[i + 1];
        if ((b0 == 0xD8u || b0 == 0xD9u || b0 == 0xDAu || b0 == 0xDBu) && (b1 & 0xC0u) == 0x80u) {
            return 1; /* U+0600..U+06FF Arabic */
        }
    }
    return 0;
}

static TTF_Font *open_fallback(const char *path, float ptsize) {
    return path ? TTF_OpenFont(path, ptsize) : NULL;
}

static font_entry_t *get_font(slime_desktop_v1_t *ctx, float font_px, float scale, uint32_t flags) {
    if (!ctx->ttf_ready) {
        if (!TTF_Init()) return NULL;
        ctx->ttf_ready = 1;
    }
    float phys = font_px * scale;
    if (phys < 4.0f) phys = 4.0f;
    int q = (int)(phys * 2.0f + 0.5f);
    int rtl = (flags & SLIME_DESKTOP_TEXT_RTL) != 0;
    for (size_t i = 0; i < ctx->font_count; i++) {
        if (ctx->fonts[i].phys_px_q == q && ctx->fonts[i].rtl == rtl) {
            return &ctx->fonts[i];
        }
    }
    if (ctx->font_count >= MAX_FONTS) return &ctx->fonts[0];
    TTF_Font *primary = NULL;
    if (ctx->font_mem && ctx->font_mem_len > 0) {
        SDL_IOStream *io = SDL_IOFromConstMem(ctx->font_mem, ctx->font_mem_len);
        if (io) primary = TTF_OpenFontIO(io, true, phys);
    }
    if (!primary) primary = TTF_OpenFont("runtime/slime-rt-desktop/fonts/DejaVuSans.ttf", phys);
    if (!primary) primary = TTF_OpenFont("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", phys);
    if (!primary) primary = TTF_OpenFont("/System/Library/Fonts/Supplemental/Arial.ttf", phys);
    if (!primary) primary = TTF_OpenFont("C:\\Windows\\Fonts\\segoeui.ttf", phys);
    if (!primary) return NULL;
    if (rtl) (void)TTF_SetFontDirection(primary, TTF_DIRECTION_RTL);

    font_entry_t *e = &ctx->fonts[ctx->font_count++];
    memset(e, 0, sizeof(*e));
    e->phys_px_q = q;
    e->rtl = rtl;
    e->primary = primary;
#if defined(__APPLE__)
    e->fb_arabic = open_fallback("/System/Library/Fonts/GeezaPro.ttc", phys);
    e->fb_cjk = open_fallback("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", phys);
    e->fb_emoji = open_fallback("/System/Library/Fonts/Apple Color Emoji.ttc", phys);
#elif defined(_WIN32)
    e->fb_arabic = open_fallback("C:\\Windows\\Fonts\\arial.ttf", phys);
    e->fb_cjk = open_fallback("C:\\Windows\\Fonts\\meiryo.ttc", phys);
    e->fb_emoji = open_fallback("C:\\Windows\\Fonts\\seguiemj.ttf", phys);
#else
    e->fb_arabic = open_fallback("/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf", phys);
    e->fb_cjk = open_fallback("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", phys);
    e->fb_emoji = open_fallback("/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf", phys);
#endif
    if (e->fb_arabic) (void)TTF_AddFallbackFont(primary, e->fb_arabic);
    if (e->fb_cjk) (void)TTF_AddFallbackFont(primary, e->fb_cjk);
    if (e->fb_emoji) (void)TTF_AddFallbackFont(primary, e->fb_emoji);
    return e;
}
#endif

#if defined(SLIME_HAS_SDL3)
static uint32_t sdl_mods(SDL_Keymod m) {
    uint32_t out = 0;
    if (m & SDL_KMOD_SHIFT) out |= SLIME_DESKTOP_MOD_SHIFT;
    if (m & SDL_KMOD_CTRL)  out |= SLIME_DESKTOP_MOD_CTRL;
    if (m & SDL_KMOD_ALT)   out |= SLIME_DESKTOP_MOD_ALT;
    if (m & SDL_KMOD_GUI)   out |= SLIME_DESKTOP_MOD_GUI;
    return out;
}

static size_t utf8_event_len(const char *s, size_t n) {
    if (n < SLIME_DESKTOP_TEXT_MAX) return n;
    n = SLIME_DESKTOP_TEXT_MAX - 1u;
    while (n > 0 && (((uint8_t)s[n]) & 0xC0u) == 0x80u) {
        n--;
    }
    return n;
}

/* A committed string can exceed the fixed v1 event payload. Copy it before
 * polling SDL again, keeping each queued record independently valid UTF-8. */
static slime_io_err_t queue_text_tail(
    slime_desktop_v1_t *ctx, const slime_desktop_event_t *first, const char *tail
) {
    size_t remaining = strlen(tail);
    size_t queued = ctx->q_len;
    while (remaining > 0u) {
        size_t n = utf8_event_len(tail, remaining);
        slime_desktop_event_t chunk = *first;
        memset(chunk.text, 0, sizeof(chunk.text));
        memcpy(chunk.text, tail, n);
        chunk.text_len = (uint32_t)n;
        if (n == 0u || queue_push(ctx, &chunk) != 0) {
            ctx->q_len = queued;
            return n == 0u ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_NO_SPACE;
        }
        remaining -= n;
        tail += n;
    }
    return SLIME_IO_OK;
}

static void translate_sdl_event(win_slot_t *w, const SDL_Event *sev, slime_desktop_event_t *out) {
    memset(out, 0, sizeof(*out));
    out->scale = w->scale;
    out->width = w->logical_w;
    out->height = w->logical_h;
    out->pixel_w = w->pixel_w;
    out->pixel_h = w->pixel_h;
    switch (sev->type) {
        case SDL_EVENT_QUIT:
        case SDL_EVENT_WINDOW_CLOSE_REQUESTED:
            out->kind = SLIME_DESKTOP_EV_CLOSE;
            break;
        case SDL_EVENT_KEY_DOWN:
            out->kind = SLIME_DESKTOP_EV_KEY_DOWN;
            out->keycode = (uint32_t)sev->key.key;
            out->scancode = (uint32_t)sev->key.scancode;
            out->modifiers = sdl_mods(sev->key.mod);
            out->repeat = sev->key.repeat ? 1u : 0u;
            w->stats.key_events++;
            break;
        case SDL_EVENT_KEY_UP:
            out->kind = SLIME_DESKTOP_EV_KEY_UP;
            out->keycode = (uint32_t)sev->key.key;
            out->scancode = (uint32_t)sev->key.scancode;
            out->modifiers = sdl_mods(sev->key.mod);
            w->stats.key_events++;
            break;
        case SDL_EVENT_TEXT_INPUT:
            out->kind = SLIME_DESKTOP_EV_TEXT_INPUT;
            if (sev->text.text) {
                size_t n = utf8_event_len(sev->text.text, strlen(sev->text.text));
                copy_str(out->text, sizeof(out->text), sev->text.text, n);
                out->text_len = (uint32_t)n;
            }
            w->stats.text_events++;
            break;
        case SDL_EVENT_TEXT_EDITING:
            out->kind = SLIME_DESKTOP_EV_TEXT_EDITING;
            out->sel_start = sev->edit.start;
            out->sel_len = sev->edit.length;
            if (sev->edit.text) {
                size_t n = utf8_event_len(sev->edit.text, strlen(sev->edit.text));
                copy_str(out->text, sizeof(out->text), sev->edit.text, n);
                out->text_len = (uint32_t)n;
            }
            w->stats.text_events++;
            break;
        case SDL_EVENT_MOUSE_MOTION:
            out->kind = SLIME_DESKTOP_EV_MOUSE_MOVE;
            out->x = sev->motion.x;
            out->y = sev->motion.y;
            out->dx = sev->motion.xrel;
            out->dy = sev->motion.yrel;
            w->stats.pointer_events++;
            break;
        case SDL_EVENT_MOUSE_BUTTON_DOWN:
            out->kind = SLIME_DESKTOP_EV_MOUSE_DOWN;
            out->x = sev->button.x;
            out->y = sev->button.y;
            out->button = (uint32_t)sev->button.button;
            w->stats.pointer_events++;
            break;
        case SDL_EVENT_MOUSE_BUTTON_UP:
            out->kind = SLIME_DESKTOP_EV_MOUSE_UP;
            out->x = sev->button.x;
            out->y = sev->button.y;
            out->button = (uint32_t)sev->button.button;
            w->stats.pointer_events++;
            break;
        case SDL_EVENT_MOUSE_WHEEL:
            out->kind = SLIME_DESKTOP_EV_MOUSE_WHEEL;
            out->dx = sev->wheel.x;
            out->dy = sev->wheel.y;
            out->x = sev->wheel.mouse_x;
            out->y = sev->wheel.mouse_y;
            w->stats.pointer_events++;
            break;
        case SDL_EVENT_WINDOW_RESIZED:
        case SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED: {
            int lw = 0, lh = 0, pw = 0, ph = 0;
            SDL_GetWindowSize(w->sdl_win, &lw, &lh);
            SDL_GetWindowSizeInPixels(w->sdl_win, &pw, &ph);
            if (lw > 0 && lh > 0) { w->logical_w = (uint32_t)lw; w->logical_h = (uint32_t)lh; }
            if (pw > 0 && ph > 0) { w->pixel_w = (uint32_t)pw; w->pixel_h = (uint32_t)ph; }
            if (w->software && w->sdl_surf &&
                ((uint32_t)w->sdl_surf->w != w->pixel_w || (uint32_t)w->sdl_surf->h != w->pixel_h)) {
                if (w->sdl_ren) { SDL_DestroyRenderer(w->sdl_ren); w->sdl_ren = NULL; }
                if (w->owns_surf) {
                    SDL_DestroySurface(w->sdl_surf);
                    w->owns_surf = 0;
                }
                w->sdl_surf = SDL_GetWindowSurface(w->sdl_win);
                w->sdl_ren = w->sdl_surf ? SDL_CreateSoftwareRenderer(w->sdl_surf) : NULL;
            }
            out->kind = SLIME_DESKTOP_EV_RESIZE;
            out->width = w->logical_w;
            out->height = w->logical_h;
            out->pixel_w = w->pixel_w;
            out->pixel_h = w->pixel_h;
            w->stats.resize_events++;
#if defined(SLIME_HAS_A11Y)
            if (w->a11y) {
                (void)slime_a11y_set_root_bounds(w->a11y, 0.0, 0.0, (double)w->logical_w, (double)w->logical_h);
            }
#endif
            break;
        }
        case SDL_EVENT_WINDOW_DISPLAY_SCALE_CHANGED: {
            float sc = SDL_GetWindowDisplayScale(w->sdl_win);
            if (sc > 0.0f) w->scale = sc;
            out->kind = SLIME_DESKTOP_EV_SCALE;
            out->scale = w->scale;
            break;
        }
        case SDL_EVENT_WINDOW_FOCUS_GAINED:
            out->kind = SLIME_DESKTOP_EV_FOCUS_GAINED;
#if defined(SLIME_HAS_A11Y)
            if (w->a11y) (void)slime_a11y_set_focus_state(w->a11y, 1);
#endif
            break;
        case SDL_EVENT_WINDOW_FOCUS_LOST:
            out->kind = SLIME_DESKTOP_EV_FOCUS_LOST;
#if defined(SLIME_HAS_A11Y)
            if (w->a11y) (void)slime_a11y_set_focus_state(w->a11y, 0);
#endif
            break;
        case SDL_EVENT_CLIPBOARD_UPDATE:
            out->kind = SLIME_DESKTOP_EV_CLIPBOARD;
            break;
        case SDL_EVENT_DROP_FILE:
            out->kind = SLIME_DESKTOP_EV_DROP_FILE;
            if (sev->drop.data) {
                const char *base = strrchr(sev->drop.data, '/');
                base = base ? base + 1 : sev->drop.data;
                size_t n = strlen(base);
                if (n >= SLIME_DESKTOP_TEXT_MAX) n = SLIME_DESKTOP_TEXT_MAX - 1u;
                copy_str(out->text, sizeof(out->text), base, n);
                out->text_len = (uint32_t)n;
            }
            break;
        default:
            out->kind = SLIME_DESKTOP_EV_NONE;
            break;
    }
}

typedef struct {
    _Atomic int refs;
    _Atomic int done;
    _Atomic int ok;
    char       *path;
} dialog_state_t;

static void dialog_state_release(dialog_state_t *st) {
    if (atomic_fetch_sub_explicit(&st->refs, 1, memory_order_acq_rel) == 1) {
        free(st->path);
        free(st);
    }
}

static void SDLCALL dialog_cb(void *userdata, const char *const *filelist, int filter) {
    (void)filter;
    dialog_state_t *st = (dialog_state_t *)userdata;
    if (filelist && filelist[0] && filelist[0][0]) {
        size_t n = strlen(filelist[0]);
        char *dup = (char *)malloc(n + 1u);
        if (dup) {
            memcpy(dup, filelist[0], n + 1u);
            st->path = dup;
            atomic_store_explicit(&st->ok, 1, memory_order_release);
        }
    }
    atomic_store_explicit(&st->done, 1, memory_order_release);
    dialog_state_release(st);
}

static void sdl_apply_clip(win_slot_t *w) {
    if (!w->sdl_ren) return;
    if (w->clip_depth == 0) {
        SDL_SetRenderClipRect(w->sdl_ren, NULL);
    } else {
        clip_rect_t c = w->clips[w->clip_depth - 1u];
        SDL_Rect r = {c.x, c.y, c.w, c.h};
        SDL_SetRenderClipRect(w->sdl_ren, &r);
    }
}

static void sdl_fill_rect(win_slot_t *w, float x, float y, float rw, float rh, float rad, slime_rgba_t c) {
    float s = w->scale;
    SDL_SetRenderDrawBlendMode(w->sdl_ren, c.a < 255u ? SDL_BLENDMODE_BLEND : SDL_BLENDMODE_NONE);
    SDL_SetRenderDrawColor(w->sdl_ren, c.r, c.g, c.b, c.a);
    SDL_FRect r = {x * s, y * s, rw * s, rh * s};
    if (rad <= 0.5f) {
        SDL_RenderFillRect(w->sdl_ren, &r);
        return;
    }
    /* Rounded rect fallback: crisp center strips + corner circles via triangles. */
    float pr = rad * s;
    if (pr > r.w * 0.5f) pr = r.w * 0.5f;
    if (pr > r.h * 0.5f) pr = r.h * 0.5f;
    SDL_FRect mid = {r.x, r.y + pr, r.w, r.h - 2.0f * pr};
    SDL_FRect top = {r.x + pr, r.y, r.w - 2.0f * pr, pr};
    SDL_FRect bot = {r.x + pr, r.y + r.h - pr, r.w - 2.0f * pr, pr};
    SDL_RenderFillRect(w->sdl_ren, &mid);
    SDL_RenderFillRect(w->sdl_ren, &top);
    SDL_RenderFillRect(w->sdl_ren, &bot);
    float cx[4] = {r.x + pr, r.x + r.w - pr, r.x + r.w - pr, r.x + pr};
    float cy[4] = {r.y + pr, r.y + pr, r.y + r.h - pr, r.y + r.h - pr};
    float a0[4] = {3.14159265f, 4.71238898f, 0.0f, 1.57079633f};
    SDL_FColor fc = {c.r / 255.0f, c.g / 255.0f, c.b / 255.0f, c.a / 255.0f};
    const int segs = 8;
    SDL_Vertex verts[1 + 8 + 1];
    int idx[8 * 3];
    for (int corner = 0; corner < 4; corner++) {
        verts[0].position.x = cx[corner];
        verts[0].position.y = cy[corner];
        verts[0].color = fc;
        verts[0].tex_coord.x = 0.0f;
        verts[0].tex_coord.y = 0.0f;
        for (int i = 0; i <= segs; i++) {
            float ang = a0[corner] + (1.57079633f * (float)i) / (float)segs;
            verts[1 + i].position.x = cx[corner] + cosf(ang) * pr;
            verts[1 + i].position.y = cy[corner] + sinf(ang) * pr;
            verts[1 + i].color = fc;
            verts[1 + i].tex_coord.x = 0.0f;
            verts[1 + i].tex_coord.y = 0.0f;
        }
        for (int i = 0; i < segs; i++) {
            idx[i * 3 + 0] = 0;
            idx[i * 3 + 1] = 1 + i;
            idx[i * 3 + 2] = 2 + i;
        }
        SDL_RenderGeometry(w->sdl_ren, NULL, verts, segs + 2, idx, segs * 3);
    }
}
#endif

/* ---------- Public API: Lifecycle ---------- */

slime_io_err_t slime_desktop_create_denied(slime_desktop_v1_t **out_ctx) {
    if (!out_ctx) return SLIME_IO_ERR_INVALID_INPUT;
    slime_desktop_v1_t *c = (slime_desktop_v1_t *)calloc(1, sizeof(*c));
    if (!c) return SLIME_IO_ERR_NO_SPACE;
    c->kind = SLIME_DESKTOP_BACKEND_DENIED;
    *out_ctx = c;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_create_headless(uint32_t options, slime_desktop_v1_t **out_ctx) {
    if (!out_ctx) return SLIME_IO_ERR_INVALID_INPUT;
    slime_desktop_v1_t *c = (slime_desktop_v1_t *)calloc(1, sizeof(*c));
    if (!c) return SLIME_IO_ERR_NO_SPACE;
    c->kind = SLIME_DESKTOP_BACKEND_HEADLESS;
    c->options = options;
    *out_ctx = c;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_create_replay(
    const uint8_t *record_bytes,
    size_t record_len,
    slime_desktop_v1_t **out_ctx
) {
    if (!out_ctx) return SLIME_IO_ERR_INVALID_INPUT;
    slime_desktop_v1_t *c = (slime_desktop_v1_t *)calloc(1, sizeof(*c));
    if (!c) return SLIME_IO_ERR_NO_SPACE;
    c->kind = SLIME_DESKTOP_BACKEND_REPLAY;
    if (record_bytes && record_len > 0) {
        if (record_len < 12u) { free(c); return SLIME_IO_ERR_INVALID_INPUT; }
        uint32_t magic = 0, ver = 0, csum = 0;
        memcpy(&magic, record_bytes, 4);
        memcpy(&ver, record_bytes + 4, 4);
        memcpy(&csum, record_bytes + record_len - 4, 4);
        if (magic != SLIME_DESKTOP_RECORD_MAGIC || ver != SLIME_DESKTOP_V1_ABI_VERSION) {
            free(c);
            return SLIME_IO_ERR_INVALID_INPUT;
        }
        size_t body = record_len - 12u;
        if (fnv1a_32(record_bytes + 8, body) != csum || (body % sizeof(slime_desktop_event_t)) != 0) {
            free(c);
            return SLIME_IO_ERR_INVALID_INPUT;
        }
        size_t count = body / sizeof(slime_desktop_event_t);
        for (size_t i = 0; i < count; i++) {
            slime_desktop_event_t ev;
            memcpy(&ev, record_bytes + 8 + i * sizeof(ev), sizeof(ev));
            if (ev.text_len >= SLIME_DESKTOP_TEXT_MAX) {
                slime_desktop_destroy(c);
                return SLIME_IO_ERR_INVALID_INPUT;
            }
            ev.text[ev.text_len] = '\0';
            if (queue_push(c, &ev) != 0) { slime_desktop_destroy(c); return SLIME_IO_ERR_NO_SPACE; }
        }
    }
    *out_ctx = c;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_create_sdl(uint32_t options, slime_desktop_v1_t **out_ctx) {
    if (!out_ctx) return SLIME_IO_ERR_INVALID_INPUT;
#if !defined(SLIME_HAS_SDL3)
    (void)options;
    return SLIME_IO_ERR_NOT_SUPPORTED;
#else
    if ((options & SLIME_DESKTOP_FLAG_PREFER_WL) && !getenv("SDL_VIDEO_DRIVER")) {
        SDL_SetHint(SDL_HINT_VIDEO_DRIVER, "wayland,x11");
    } else if ((options & SLIME_DESKTOP_FLAG_PREFER_X11) && !getenv("SDL_VIDEO_DRIVER")) {
        SDL_SetHint(SDL_HINT_VIDEO_DRIVER, "x11,wayland");
    }
    if (!SDL_Init(SDL_INIT_VIDEO)) {
        return SLIME_IO_ERR_IO;
    }
    slime_desktop_v1_t *c = (slime_desktop_v1_t *)calloc(1, sizeof(*c));
    if (!c) { SDL_Quit(); return SLIME_IO_ERR_NO_SPACE; }
    c->sdl_ready = 1;
    c->options = options;
    const char *drv = SDL_GetCurrentVideoDriver();
    if (drv && strcmp(drv, "wayland") == 0) c->kind = SLIME_DESKTOP_BACKEND_SDL_WAYLAND;
    else if (drv && strcmp(drv, "x11") == 0) c->kind = SLIME_DESKTOP_BACKEND_SDL_X11;
    else if (drv && strcmp(drv, "cocoa") == 0) c->kind = SLIME_DESKTOP_BACKEND_SDL_COCOA;
    else if (drv && strcmp(drv, "windows") == 0) c->kind = SLIME_DESKTOP_BACKEND_SDL_WIN32;
    else c->kind = SLIME_DESKTOP_BACKEND_SDL_X11;
    *out_ctx = c;
    return SLIME_IO_OK;
#endif
}

void slime_desktop_destroy(slime_desktop_v1_t *ctx) {
    if (!ctx) return;
#if defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
    if (ctx->owns_macos_menu) {
        slime_menu_macos_clear();
        ctx->owns_macos_menu = 0;
    }
#endif
    for (uint32_t i = 0; i < MAX_WINDOWS; i++) {
        if (ctx->wins[i].alive) {
            (void)slime_desktop_close(ctx, make_handle(i, ctx->wins[i].gen));
        }
        free(ctx->wins[i].fb);
    }
    for (uint32_t i = 0; i < MAX_FILES; i++) {
        if (ctx->files[i].alive) {
            file_slot_t *f = &ctx->files[i];
            if (f->fd >= 0) { (void)SLIME_CLOSE(f->fd); f->fd = -1; }
            if (f->is_save && f->save_started && f->tmp_path) {
                (void)SLIME_UNLINK(f->tmp_path);
            }
            free(f->tmp_path);
            free(f->pending);
            free(f->path);
            free(f->mem);
            free(f->name);
            memset(f, 0, sizeof(*f));
        }
    }
#if defined(SLIME_HAS_SDL3_TTF)
    for (size_t i = 0; i < ctx->font_count; i++) {
        if (ctx->fonts[i].primary) TTF_CloseFont(ctx->fonts[i].primary);
        if (ctx->fonts[i].fb_arabic) TTF_CloseFont(ctx->fonts[i].fb_arabic);
        if (ctx->fonts[i].fb_cjk) TTF_CloseFont(ctx->fonts[i].fb_cjk);
        if (ctx->fonts[i].fb_emoji) TTF_CloseFont(ctx->fonts[i].fb_emoji);
    }
    if (ctx->ttf_ready) TTF_Quit();
#endif
#if defined(SLIME_HAS_SDL3)
    if (ctx->sdl_ready) SDL_Quit();
#endif
    free(ctx->rec_buf);
    free(ctx->queue);
    free(ctx->clipboard);
    free(ctx->replay_open_name);
    free(ctx->replay_open_data);
    free(ctx->replay_save_name);
    free(ctx->replay_save_data);
    free(ctx->font_mem);
    free(ctx);
}

slime_desktop_backend_t slime_desktop_backend_kind(const slime_desktop_v1_t *ctx) {
    return ctx ? ctx->kind : SLIME_DESKTOP_BACKEND_DENIED;
}

const char *slime_desktop_backend_name(const slime_desktop_v1_t *ctx) {
    if (!ctx) return "denied";
    switch (ctx->kind) {
        case SLIME_DESKTOP_BACKEND_DENIED:      return "denied";
        case SLIME_DESKTOP_BACKEND_HEADLESS:    return "headless";
        case SLIME_DESKTOP_BACKEND_REPLAY:      return "replay";
        case SLIME_DESKTOP_BACKEND_SDL_WAYLAND: return "sdl-wayland";
        case SLIME_DESKTOP_BACKEND_SDL_X11:     return "sdl-x11";
        case SLIME_DESKTOP_BACKEND_SDL_COCOA:   return "sdl-cocoa";
        case SLIME_DESKTOP_BACKEND_SDL_WIN32:   return "sdl-win32";
    }
    return "unknown";
}

int slime_desktop_is_software(const slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win((slime_desktop_v1_t *)ctx, win);
    return w ? w->software : 1;
}

/* ---------- Recording & Replay ---------- */

slime_io_err_t slime_desktop_record_start(slime_desktop_v1_t *ctx) {
    if (!ctx) return SLIME_IO_ERR_INVALID_INPUT;
    ctx->rec_len = 0;
    ctx->recording = 1;
    uint32_t magic = SLIME_DESKTOP_RECORD_MAGIC;
    uint32_t ver = SLIME_DESKTOP_V1_ABI_VERSION;
    if (rec_append(ctx, (const uint8_t *)&magic, 4) != 0 ||
        rec_append(ctx, (const uint8_t *)&ver, 4) != 0) {
        ctx->recording = 0;
        return SLIME_IO_ERR_NO_SPACE;
    }
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_record_stop(slime_desktop_v1_t *ctx) {
    if (!ctx || !ctx->recording) return SLIME_IO_ERR_INVALID_INPUT;
    uint32_t csum = fnv1a_32(ctx->rec_buf + 8, ctx->rec_len - 8);
    int rc = rec_append(ctx, (const uint8_t *)&csum, 4);
    ctx->recording = 0;
    return rc == 0 ? SLIME_IO_OK : SLIME_IO_ERR_NO_SPACE;
}

slime_io_err_t slime_desktop_record_bytes(
    const slime_desktop_v1_t *ctx,
    const uint8_t **out_ptr,
    size_t *out_len
) {
    if (!ctx || !out_ptr || !out_len) return SLIME_IO_ERR_INVALID_INPUT;
    *out_ptr = ctx->rec_buf;
    *out_len = ctx->rec_len;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_replay_push_event(
    slime_desktop_v1_t *ctx,
    const slime_desktop_event_t *ev
) {
    if (!ctx || !ev) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    return queue_push(ctx, ev) == 0 ? SLIME_IO_OK : SLIME_IO_ERR_NO_SPACE;
}

slime_io_err_t slime_desktop_replay_queue_open_file(
    slime_desktop_v1_t *ctx,
    const char *display_name,
    const uint8_t *data,
    size_t len
) {
    if (!ctx || !display_name) return SLIME_IO_ERR_INVALID_INPUT;
    char *nm = dup_cstr(display_name);
    if (!nm) return SLIME_IO_ERR_NO_SPACE;
    free(ctx->replay_open_data);
    ctx->replay_open_data = NULL;
    ctx->replay_open_len = 0;
    if (data && len > 0) {
        ctx->replay_open_data = (uint8_t *)malloc(len);
        if (!ctx->replay_open_data) { free(nm); return SLIME_IO_ERR_NO_SPACE; }
        memcpy(ctx->replay_open_data, data, len);
        ctx->replay_open_len = len;
    }
    free(ctx->replay_open_name);
    ctx->replay_open_name = nm;
    ctx->has_replay_open = 1;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_replay_queue_save_file(
    slime_desktop_v1_t *ctx,
    const char *display_name
) {
    if (!ctx || !display_name) return SLIME_IO_ERR_INVALID_INPUT;
    char *nm = dup_cstr(display_name);
    if (!nm) return SLIME_IO_ERR_NO_SPACE;
    free(ctx->replay_save_name);
    ctx->replay_save_name = nm;
    ctx->has_replay_save = 1;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_replay_last_saved(
    const slime_desktop_v1_t *ctx,
    const uint8_t **out_ptr,
    size_t *out_len
) {
    if (!ctx || !out_ptr || !out_len) return SLIME_IO_ERR_INVALID_INPUT;
    *out_ptr = ctx->replay_save_data;
    *out_len = ctx->replay_save_len;
    return SLIME_IO_OK;
}

/* ---------- Window Lifecycle & Events ---------- */

slime_io_err_t slime_desktop_open(
    slime_desktop_v1_t *ctx,
    const char *title_utf8,
    uint32_t width,
    uint32_t height,
    uint32_t flags,
    uint64_t *out_win
) {
    if (!ctx || !out_win || width == 0 || height == 0 || width > 16384u || height > 16384u) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    uint32_t slot = MAX_WINDOWS;
#if defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
    if (ctx->owns_macos_menu) {
        slime_menu_macos_clear();
        ctx->owns_macos_menu = 0;
    }
#endif
    for (uint32_t i = 0; i < MAX_WINDOWS; i++) {
        if (!ctx->wins[i].alive) { slot = i; break; }
    }
    if (slot == MAX_WINDOWS) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    win_slot_t *w = &ctx->wins[slot];
    uint32_t next_gen = w->gen + 1u;
    if (next_gen == 0) next_gen = 1u;
    memset(w, 0, sizeof(*w));
    w->gen = next_gen;
    w->logical_w = width;
    w->logical_h = height;
    w->scale = 1.0f;
    w->pixel_w = width;
    w->pixel_h = height;
    w->refresh_hz = 60.0f;
    w->flags = (int)(flags | ctx->options);
    w->software = (w->flags & SLIME_DESKTOP_FLAG_SOFTWARE) != 0 ||
                  ctx->kind == SLIME_DESKTOP_BACKEND_HEADLESS ||
                  ctx->kind == SLIME_DESKTOP_BACKEND_REPLAY;

#if defined(SLIME_HAS_SDL3)
#if defined(_WIN32) && defined(SLIME_HAS_A11Y)
    int defer_show = 0;
#endif
    if (ctx->sdl_ready) {
        SDL_WindowFlags wf = 0;
        if (w->flags & SLIME_DESKTOP_FLAG_RESIZABLE) wf |= SDL_WINDOW_RESIZABLE;
        if (w->flags & SLIME_DESKTOP_FLAG_HIDPI)     wf |= SDL_WINDOW_HIGH_PIXEL_DENSITY;
        if (w->flags & SLIME_DESKTOP_FLAG_HIDDEN)    wf |= SDL_WINDOW_HIDDEN;
#if defined(_WIN32) && defined(SLIME_HAS_A11Y)
        /* AccessKit Win32 subclassing panics if attached after the HWND is shown. */
        defer_show = !(w->flags & SLIME_DESKTOP_FLAG_HIDDEN);
        if (defer_show) wf |= SDL_WINDOW_HIDDEN;
#endif
        w->sdl_win = SDL_CreateWindow(title_utf8 ? title_utf8 : "Slime", (int)width, (int)height, wf);
        if (!w->sdl_win) return SLIME_IO_ERR_IO;
        if (!w->software) {
            w->sdl_ren = SDL_CreateRenderer(w->sdl_win, NULL);
            if (!w->sdl_ren) w->software = 1;
        }
        if (w->software) {
            w->sdl_surf = SDL_GetWindowSurface(w->sdl_win);
            if (w->sdl_surf) w->sdl_ren = SDL_CreateSoftwareRenderer(w->sdl_surf);
            if (!w->sdl_ren) {
                SDL_DestroyWindow(w->sdl_win);
                w->sdl_win = NULL;
                return SLIME_IO_ERR_IO;
            }
        } else if (!(w->flags & SLIME_DESKTOP_FLAG_NO_VSYNC)) {
            (void)SDL_SetRenderVSync(w->sdl_ren, 1);
        }
        SDL_DisplayID did = SDL_GetDisplayForWindow(w->sdl_win);
        const SDL_DisplayMode *dm = did ? SDL_GetCurrentDisplayMode(did) : NULL;
        if (dm && dm->refresh_rate >= 24.0f && dm->refresh_rate <= 480.0f) {
            w->refresh_hz = dm->refresh_rate;
        }
        int lw = 0, lh = 0, pw = 0, ph = 0;
        SDL_GetWindowSize(w->sdl_win, &lw, &lh);
        SDL_GetWindowSizeInPixels(w->sdl_win, &pw, &ph);
        if (lw > 0 && lh > 0) { w->logical_w = (uint32_t)lw; w->logical_h = (uint32_t)lh; }
        if (pw > 0 && ph > 0) { w->pixel_w = (uint32_t)pw; w->pixel_h = (uint32_t)ph; }
        float sc = SDL_GetWindowDisplayScale(w->sdl_win);
        if (sc > 0.0f) w->scale = sc;
        (void)SDL_StartTextInput(w->sdl_win);
    }
#else
    (void)title_utf8;
#endif
    w->stats.software_renderer = w->software;
    w->last_frame_ns = mono_now_ns();
    w->next_frame_ns = w->last_frame_ns;
#if defined(SLIME_HAS_A11Y)
    if (slime_a11y_create(&w->a11y) == SLIME_IO_OK && w->a11y) {
        (void)slime_a11y_set_window_title(w->a11y, title_utf8 ? title_utf8 : "Slime");
        (void)slime_a11y_set_root_bounds(w->a11y, 0.0, 0.0, (double)w->logical_w, (double)w->logical_h);
#if defined(SLIME_HAS_SDL3) && defined(__linux__)
        if (w->sdl_win) (void)slime_a11y_attach_linux(w->a11y);
#elif defined(SLIME_HAS_SDL3) && defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
        if (w->sdl_win) {
            void *ns_win = SDL_GetPointerProperty(
                SDL_GetWindowProperties(w->sdl_win), SDL_PROP_WINDOW_COCOA_WINDOW_POINTER, NULL);
            if (ns_win) {
                const char *cls = slime_macos_window_class_if_needs_forwarder(ns_win);
                (void)slime_a11y_attach_macos_window(w->a11y, ns_win, cls);
            }
        }
#elif defined(SLIME_HAS_SDL3) && defined(_WIN32)
        if (w->sdl_win) {
            void *hwnd = SDL_GetPointerProperty(
                SDL_GetWindowProperties(w->sdl_win), SDL_PROP_WINDOW_WIN32_HWND_POINTER, NULL);
            if (hwnd) (void)slime_a11y_attach_windows_hwnd(w->a11y, hwnd);
        }
#endif
    }
#endif
#if defined(SLIME_HAS_SDL3) && defined(_WIN32) && defined(SLIME_HAS_A11Y)
    if (w->sdl_win && defer_show) {
        (void)SDL_ShowWindow(w->sdl_win);
    }
#endif
    w->alive = 1;
    *out_win = make_handle(slot, w->gen);
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_close(slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    for (uint32_t i = 0; i < MAX_IMAGES; i++) {
        if (w->images[i].alive) {
#if defined(SLIME_HAS_SDL3)
            if (w->images[i].tex) SDL_DestroyTexture(w->images[i].tex);
#endif
            free(w->images[i].rgba);
            w->images[i].alive = 0;
        }
    }
#if defined(SLIME_HAS_A11Y)
    if (w->a11y) {
        slime_a11y_destroy(w->a11y);
        w->a11y = NULL;
    }
#endif
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_win) (void)SDL_StopTextInput(w->sdl_win);
    if (w->sdl_ren) { SDL_DestroyRenderer(w->sdl_ren); w->sdl_ren = NULL; }
    if (w->owns_surf && w->sdl_surf) { SDL_DestroySurface(w->sdl_surf); }
    w->sdl_surf = NULL;
    w->owns_surf = 0;
    if (w->sdl_win) { SDL_DestroyWindow(w->sdl_win); w->sdl_win = NULL; }
#endif
    w->alive = 0;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_set_title(slime_desktop_v1_t *ctx, uint64_t win, const char *title_utf8) {
    win_slot_t *w = get_win(ctx, win);
    if (!w || !title_utf8) return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_win) SDL_SetWindowTitle(w->sdl_win, title_utf8);
#endif
#if defined(SLIME_HAS_A11Y)
    if (w->a11y) (void)slime_a11y_set_window_title(w->a11y, title_utf8);
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_get_size(
    const slime_desktop_v1_t *ctx,
    uint64_t win,
    uint32_t *out_logical_w,
    uint32_t *out_logical_h,
    uint32_t *out_pixel_w,
    uint32_t *out_pixel_h,
    float *out_scale
) {
    win_slot_t *w = get_win((slime_desktop_v1_t *)ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    if (out_logical_w) *out_logical_w = w->logical_w;
    if (out_logical_h) *out_logical_h = w->logical_h;
    if (out_pixel_w)   *out_pixel_w = w->pixel_w;
    if (out_pixel_h)   *out_pixel_h = w->pixel_h;
    if (out_scale)     *out_scale = w->scale;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_set_scale(slime_desktop_v1_t *ctx, uint64_t win, float scale) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    if (!(isfinite(scale) && scale >= 0.5f && scale <= 4.0f)) return SLIME_IO_ERR_INVALID_INPUT;
    w->scale = scale;
    w->pixel_w = (uint32_t)floorf((float)w->logical_w * scale + 0.5f);
    w->pixel_h = (uint32_t)floorf((float)w->logical_h * scale + 0.5f);
    if (w->pixel_w == 0) w->pixel_w = 1u;
    if (w->pixel_h == 0) w->pixel_h = 1u;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_win) {
        SDL_SetWindowSize(w->sdl_win, (int)w->pixel_w, (int)w->pixel_h);
        if (w->software) {
            if (w->sdl_ren) { SDL_DestroyRenderer(w->sdl_ren); w->sdl_ren = NULL; }
            if (w->owns_surf && w->sdl_surf) { SDL_DestroySurface(w->sdl_surf); }
            w->owns_surf = 0;
            w->sdl_surf = SDL_GetWindowSurface(w->sdl_win);
            if (!w->sdl_surf || (uint32_t)w->sdl_surf->w != w->pixel_w ||
                (uint32_t)w->sdl_surf->h != w->pixel_h) {
                /* Headless/WM-less X11 may defer resize; use exact physical offscreen surface. */
                w->sdl_surf = SDL_CreateSurface((int)w->pixel_w, (int)w->pixel_h, SDL_PIXELFORMAT_RGBA32);
                w->owns_surf = w->sdl_surf ? 1 : 0;
            }
            if (w->sdl_surf) w->sdl_ren = SDL_CreateSoftwareRenderer(w->sdl_surf);
        }
    }
#endif
    return SLIME_IO_OK;
}

float slime_desktop_get_refresh_hz(const slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win((slime_desktop_v1_t *)ctx, win);
    return w ? w->refresh_hz : 60.0f;
}

slime_io_err_t slime_desktop_get_stats(
    const slime_desktop_v1_t *ctx,
    uint64_t win,
    slime_desktop_stats_t *out_stats
) {
    win_slot_t *w = get_win((slime_desktop_v1_t *)ctx, win);
    if (!w || !out_stats) return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    *out_stats = w->stats;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_next_event(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    int32_t timeout_ms,
    slime_desktop_event_t *out_ev
) {
    if (!ctx || !out_ev) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    memset(out_ev, 0, sizeof(*out_ev));
    if (queue_pop(ctx, out_ev)) {
        w->stats.events_delivered++;
        record_event_if_on(ctx, out_ev);
        return SLIME_IO_OK;
    }
#if defined(SLIME_HAS_A11Y)
    if (w->a11y && slime_a11y_pop_action(w->a11y, out_ev)) {
        w->stats.events_delivered++;
        record_event_if_on(ctx, out_ev);
        return SLIME_IO_OK;
    }
#endif
#if defined(SLIME_HAS_SDL3)
    if (ctx->sdl_ready) {
        SDL_Event sev;
        int got = 0;
        if (timeout_ms == 0) {
            got = SDL_PollEvent(&sev) ? 1 : 0;
        } else if (timeout_ms < 0) {
            got = SDL_WaitEvent(&sev) ? 1 : 0;
        } else {
            got = SDL_WaitEventTimeout(&sev, timeout_ms) ? 1 : 0;
        }
        while (got) {
            translate_sdl_event(w, &sev, out_ev);
            if (sev.type == SDL_EVENT_TEXT_INPUT && sev.text.text && sev.text.text[out_ev->text_len]) {
                slime_io_err_t err = queue_text_tail(ctx, out_ev, sev.text.text + out_ev->text_len);
                if (err != SLIME_IO_OK) return err;
            }
            if (out_ev->kind != SLIME_DESKTOP_EV_NONE) {
                w->stats.events_delivered++;
                record_event_if_on(ctx, out_ev);
                return SLIME_IO_OK;
            }
            got = SDL_PollEvent(&sev) ? 1 : 0;
        }
    }
#else
    (void)timeout_ms;
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_text_input_start(
    slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float w_rect, float h_rect
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_win) {
        SDL_Rect r = {(int)x, (int)y, (int)w_rect, (int)h_rect};
        (void)SDL_SetTextInputArea(w->sdl_win, &r, 0);
        if (!SDL_TextInputActive(w->sdl_win) && !SDL_StartTextInput(w->sdl_win)) {
            return SLIME_IO_ERR_IO;
        }
    }
#else
    (void)x; (void)y; (void)w_rect; (void)h_rect;
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_text_input_stop(slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_win) (void)SDL_StopTextInput(w->sdl_win);
#endif
    return SLIME_IO_OK;
}

/* ---------- Frame Pacing ---------- */

slime_io_err_t slime_desktop_begin_frame(
    slime_desktop_v1_t *ctx, uint64_t win, uint64_t *out_dt_ns
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w || !out_dt_ns) return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    uint64_t now = mono_now_ns();
    uint64_t dt = now > w->last_frame_ns ? (now - w->last_frame_ns) : 0u;
    w->last_frame_ns = now;
    w->stats.last_dt_ns = dt;
    *out_dt_ns = dt;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_end_frame(slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        SDL_RenderPresent(w->sdl_ren);
        if (w->software && !w->owns_surf && w->sdl_win) (void)SDL_UpdateWindowSurface(w->sdl_win);
    }
#endif
    if (ctx->kind != SLIME_DESKTOP_BACKEND_REPLAY && !(w->flags & SLIME_DESKTOP_FLAG_NO_VSYNC)) {
        uint64_t period_ns = (uint64_t)(1000000000.0 / (double)(w->refresh_hz > 1.0f ? w->refresh_hz : 60.0f));
        w->next_frame_ns += period_ns;
        uint64_t now = mono_now_ns();
        if (w->next_frame_ns > now) {
            sleep_until_ns(w->next_frame_ns);
        } else if (now - w->next_frame_ns > period_ns * 4u) {
            w->next_frame_ns = now;
        }
    }
    w->stats.frames_presented++;
    return SLIME_IO_OK;
}

/* ---------- Clipboard ---------- */

slime_io_err_t slime_desktop_clipboard_get(
    slime_desktop_v1_t *ctx, uint64_t win, char *dst, size_t cap, size_t *out_len
) {
    if (!ctx || !dst || cap == 0 || !out_len) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    if (!get_win(ctx, win)) return SLIME_IO_ERR_STALE_HANDLE;
    const char *src = ctx->clipboard ? ctx->clipboard : "";
    size_t n = ctx->clipboard_len;
#if defined(SLIME_HAS_SDL3)
    char *sdl_text = NULL;
    if (ctx->sdl_ready && SDL_HasClipboardText()) {
        sdl_text = SDL_GetClipboardText();
        if (sdl_text) { src = sdl_text; n = strlen(sdl_text); }
    }
#endif
    slime_io_err_t err = SLIME_IO_OK;
    if (!utf8_valid((const uint8_t *)src, n)) {
        err = SLIME_IO_ERR_INVALID_INPUT;
    } else if (n > (size_t)SLIME_DESKTOP_CLIPBOARD_MAX) {
        err = SLIME_IO_ERR_LIMIT_EXCEEDED;
    } else if (cap <= n) {
        err = SLIME_IO_ERR_LIMIT_EXCEEDED;
    } else {
        memcpy(dst, src, n);
        dst[n] = '\0';
    }
    *out_len = n;
#if defined(SLIME_HAS_SDL3)
    if (sdl_text) SDL_free(sdl_text);
#endif
    return err;
}

slime_io_err_t slime_desktop_clipboard_set(
    slime_desktop_v1_t *ctx, uint64_t win, const char *text, size_t text_len
) {
    if (!ctx || (!text && text_len > 0)) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    if (!get_win(ctx, win)) return SLIME_IO_ERR_STALE_HANDLE;
    if (text_len > (size_t)SLIME_DESKTOP_CLIPBOARD_MAX) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    if (!utf8_valid((const uint8_t *)(text ? text : ""), text_len)) return SLIME_IO_ERR_INVALID_INPUT;
    char *dup = (char *)malloc(text_len + 1u);
    if (!dup) return SLIME_IO_ERR_NO_SPACE;
    if (text_len > 0) memcpy(dup, text, text_len);
    dup[text_len] = '\0';
#if defined(SLIME_HAS_SDL3)
    if (ctx->sdl_ready) {
        if (text_len > 0 && memchr(text, '\0', text_len) != NULL) { free(dup); return SLIME_IO_ERR_INVALID_INPUT; }
        if (!SDL_SetClipboardText(dup)) { free(dup); return SLIME_IO_ERR_IO; }
    }
#endif
    free(ctx->clipboard);
    ctx->clipboard = dup;
    ctx->clipboard_len = text_len;
    return SLIME_IO_OK;
}

/* ---------- Scoped Single-File Picker ---------- */

static void file_slot_reset(file_slot_t *f) {
    free(f->path);
    free(f->mem);
    free(f->name);
    free(f->tmp_path);
    free(f->pending);
    memset(f, 0, sizeof(*f));
    f->fd = -1;
}

static void save_temp_discard(file_slot_t *f) {
    if (f->fd >= 0) { (void)SLIME_CLOSE(f->fd); f->fd = -1; }
    if (f->tmp_path) {
        (void)SLIME_UNLINK(f->tmp_path);
        free(f->tmp_path);
        f->tmp_path = NULL;
    }
}

static char *make_sibling_temp_path(slime_desktop_v1_t *ctx, const char *target, unsigned attempt) {
    const char *last = NULL;
    for (const char *p = target; *p; p++) {
        if (*p == '/' || *p == '\\') last = p;
    }
    size_t dir_len = last ? (size_t)(last - target + 1) : 0u;
    char name[96];
    snprintf(name, sizeof(name), ".slime-save-%ld-%llu-%u.tmp",
             (long)SLIME_GETPID(), (unsigned long long)ctx->tmp_seq, attempt);
    size_t name_len = strlen(name);
    char *out = (char *)malloc(dir_len + name_len + 1u);
    if (!out) return NULL;
    if (dir_len) memcpy(out, target, dir_len);
    memcpy(out + dir_len, name, name_len + 1u);
    return out;
}

static slime_fd_t open_excl_file(const char *path) {
#if defined(_WIN32)
    return _open(path, SLIME_O_CREATE, _S_IREAD | _S_IWRITE);
#else
    return open(path, SLIME_O_CREATE, 0666);
#endif
}

static int replace_file_atomic(const char *from, const char *to) {
#if defined(_WIN32)
    return MoveFileExA(from, to, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) ? 0 : -1;
#else
    return rename(from, to);
#endif
}

static void sync_parent_dir(const char *path) {
#if !defined(_WIN32)
    const char *last = strrchr(path, '/');
    if (!last) return;
    size_t dir_len = (size_t)(last - path);
    if (dir_len == 0u) dir_len = 1u; /* "/" */
    char *dir = (char *)malloc(dir_len + 1u);
    if (!dir) return;
    memcpy(dir, path, dir_len);
    dir[dir_len] = '\0';
    int dfd = open(dir, O_RDONLY);
    if (dfd >= 0) {
        (void)fsync(dfd);
        (void)close(dfd);
    }
    free(dir);
#else
    (void)path;
#endif
}

static slime_io_err_t open_save_temp(slime_desktop_v1_t *ctx, file_slot_t *f) {
    slime_fd_t fd = -1;
    char *tmp = NULL;
    for (unsigned attempt = 0; attempt < 64u; attempt++) {
        char *candidate = make_sibling_temp_path(ctx, f->path, attempt);
        if (!candidate) return SLIME_IO_ERR_NO_SPACE;
        fd = open_excl_file(candidate);
        if (fd >= 0) { tmp = candidate; break; }
        int e = errno;
        free(candidate);
        if (e == EEXIST) continue;
        return errno_to_io(e);
    }
    if (fd < 0 || !tmp) return SLIME_IO_ERR_ALREADY_EXISTS;
    ctx->tmp_seq++;
#if !defined(_WIN32)
    struct stat st;
    if (stat(f->path, &st) == 0 && S_ISREG(st.st_mode)) {
        (void)fchmod(fd, st.st_mode & 07777);
    }
#endif
    f->fd = fd;
    f->tmp_path = tmp;
    return SLIME_IO_OK;
}

static slime_io_err_t write_all_fd(slime_desktop_v1_t *ctx, file_slot_t *f, const uint8_t *src, size_t len, size_t *out_written) {
    (void)ctx;
    size_t written = 0u;
#if defined(SLIME_DESKTOP_TEST_HOOKS)
    size_t chunks = 0u;
    size_t hook_chunk = test_hook_write_chunk();
    size_t fail_after = 0u;
    int fail_write = 0;
    const char *fail_spec = getenv("SLIME_DESKTOP_TEST_FAIL_WRITE_AFTER");
    if (fail_spec && fail_spec[0]) {
        long v = strtol(fail_spec, NULL, 10);
        if (v >= 0) { fail_after = (size_t)v; fail_write = 1; }
    }
#else
    (void)f;
#endif
    while (written < len) {
#if defined(SLIME_DESKTOP_TEST_HOOKS)
        if (fail_write && written >= fail_after) {
            *out_written = written;
            return SLIME_IO_ERR_NO_SPACE;
        }
#endif
        size_t want = len - written;
        if (want > (size_t)0x40000000u) want = (size_t)0x40000000u;
#if defined(SLIME_DESKTOP_TEST_HOOKS)
        if (hook_chunk > 0u && want > hook_chunk) want = hook_chunk;
        if (fail_write && want > fail_after - written) want = fail_after - written;
#endif
        long long n = (long long)SLIME_WRITE(f->fd, src + written, want);
        if (n < 0) {
#if !defined(_WIN32)
            if (errno == EINTR) continue;
#endif
            *out_written = written;
            return errno_to_io(errno);
        }
        if (n == 0) {
            *out_written = written;
            return SLIME_IO_ERR_IO;
        }
        written += (size_t)n;
#if defined(SLIME_DESKTOP_TEST_HOOKS)
        chunks++;
        char stage[32];
        snprintf(stage, sizeof(stage), "write:%zu", chunks);
        test_hook_crash(stage);
#endif
    }
    *out_written = written;
    return SLIME_IO_OK;
}

static slime_io_err_t commit_real_save(file_slot_t *f) {
    if (f->fd < 0 || !f->tmp_path) return SLIME_IO_ERR_IO;
#if defined(SLIME_DESKTOP_TEST_HOOKS)
    test_hook_crash("fsync");
    if (getenv("SLIME_DESKTOP_TEST_FAIL_FSYNC")) {
        save_temp_discard(f);
        return SLIME_IO_ERR_NO_SPACE;
    }
#endif
    if (SLIME_FSYNC(f->fd) != 0) {
        slime_io_err_t e = errno_to_io(errno);
        save_temp_discard(f);
        return e;
    }
#if defined(SLIME_DESKTOP_TEST_HOOKS)
    test_hook_crash("before_rename");
    if (getenv("SLIME_DESKTOP_TEST_FAIL_RENAME")) {
        save_temp_discard(f);
        return SLIME_IO_ERR_IO;
    }
#endif
    if (SLIME_CLOSE(f->fd) != 0) {
        slime_io_err_t e = errno_to_io(errno);
        f->fd = -1;
        save_temp_discard(f);
        return e;
    }
    f->fd = -1;
    if (replace_file_atomic(f->tmp_path, f->path) != 0) {
        slime_io_err_t e = errno_to_io(errno);
        save_temp_discard(f);
        return e;
    }
#if defined(SLIME_DESKTOP_TEST_HOOKS)
    test_hook_crash("after_rename");
#endif
    sync_parent_dir(f->path);
    free(f->tmp_path);
    f->tmp_path = NULL;
    return SLIME_IO_OK;
}

static slime_io_err_t pending_append(file_slot_t *f, const uint8_t *src, size_t len) {
    if (len == 0u) return SLIME_IO_OK;
    if (f->pending_len > SIZE_MAX - len) return SLIME_IO_ERR_NO_SPACE;
    size_t need = f->pending_len + len;
    if (need > f->pending_cap) {
        size_t nc = f->pending_cap ? f->pending_cap : 64u;
        while (nc < need) {
            if (nc > SIZE_MAX / 2u) { nc = need; break; }
            nc *= 2u;
        }
        uint8_t *nb = (uint8_t *)realloc(f->pending, nc);
        if (!nb) return SLIME_IO_ERR_NO_SPACE;
        f->pending = nb;
        f->pending_cap = nc;
    }
    memcpy(f->pending + f->pending_len, src, len);
    f->pending_len += len;
    return SLIME_IO_OK;
}

static slime_io_err_t open_dialog_common(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    int is_save,
    const char *default_name,
    const char *filter_spec,
    uint64_t *out_file,
    char *name_buf,
    size_t name_cap,
    size_t *out_name_len
) {
    (void)filter_spec;
    if (!ctx || !out_file) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;

    uint32_t slot = MAX_FILES;
    for (uint32_t i = 0; i < MAX_FILES; i++) {
        if (!ctx->files[i].alive) { slot = i; break; }
    }
    if (slot == MAX_FILES) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    file_slot_t *f = &ctx->files[slot];
    uint32_t next_gen = f->gen + 1u;
    if (next_gen == 0) next_gen = 1u;
    memset(f, 0, sizeof(*f));
    f->gen = next_gen;
    f->is_save = is_save;
    f->fd = -1;

    if (!is_save && ctx->has_replay_open) {
        f->name = dup_cstr(ctx->replay_open_name ? ctx->replay_open_name : "");
        if (!f->name) return SLIME_IO_ERR_NO_SPACE;
        if (ctx->replay_open_len > 0) {
            f->mem = (uint8_t *)malloc(ctx->replay_open_len);
            if (!f->mem) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
            memcpy(f->mem, ctx->replay_open_data, ctx->replay_open_len);
            f->mem_len = ctx->replay_open_len;
            f->mem_cap = ctx->replay_open_len;
        }
        ctx->has_replay_open = 0;
    } else if (is_save && ctx->has_replay_save) {
        f->name = dup_cstr(ctx->replay_save_name ? ctx->replay_save_name : "");
        if (!f->name) return SLIME_IO_ERR_NO_SPACE;
        ctx->has_replay_save = 0;
    } else {
#if defined(SLIME_HAS_SDL3)
        if (!ctx->sdl_ready) return SLIME_IO_ERR_CANCELLED;
        dialog_state_t *st = (dialog_state_t *)calloc(1, sizeof(*st));
        if (!st) return SLIME_IO_ERR_NO_SPACE;
        atomic_init(&st->refs, 2);
        atomic_init(&st->done, 0);
        atomic_init(&st->ok, 0);
        if (is_save) {
            SDL_ShowSaveFileDialog(dialog_cb, st, w->sdl_win, NULL, 0, default_name);
        } else {
            SDL_ShowOpenFileDialog(dialog_cb, st, w->sdl_win, NULL, 0, default_name, false);
        }
        while (!atomic_load_explicit(&st->done, memory_order_acquire)) {
            SDL_Event ev;
            if (SDL_WaitEventTimeout(&ev, 50) && ev.type == SDL_EVENT_QUIT) break;
        }
        if (!atomic_load_explicit(&st->done, memory_order_acquire) ||
            !atomic_load_explicit(&st->ok, memory_order_acquire) || !st->path) {
            dialog_state_release(st);
            return SLIME_IO_ERR_CANCELLED;
        }
        f->path = st->path;
        st->path = NULL;
        dialog_state_release(st);
        const char *base = strrchr(f->path, '/');
        if (!base) base = strrchr(f->path, '\\');
        base = base ? base + 1 : f->path;
        f->name = dup_cstr(base);
        if (!f->name) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
#else
        (void)default_name;
        return SLIME_IO_ERR_CANCELLED;
#endif
    }
    f->alive = 1;
    *out_file = make_handle(slot, f->gen);
    if (name_buf && name_cap > 0) {
        size_t n = strlen(f->name);
        size_t wrote = copy_str_utf8(name_buf, name_cap, f->name, n);
        if (out_name_len) *out_name_len = wrote;
    } else if (out_name_len) {
        *out_name_len = strlen(f->name);
    }
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_open_file_dialog(
    slime_desktop_v1_t *ctx, uint64_t win, const char *default_name, const char *filter_spec,
    uint64_t *out_file, char *name_buf, size_t name_cap, size_t *out_name_len
) {
    return open_dialog_common(ctx, win, 0, default_name, filter_spec, out_file, name_buf, name_cap, out_name_len);
}

slime_io_err_t slime_desktop_save_file_dialog(
    slime_desktop_v1_t *ctx, uint64_t win, const char *default_name, const char *filter_spec,
    uint64_t *out_file, char *name_buf, size_t name_cap, size_t *out_name_len
) {
    return open_dialog_common(ctx, win, 1, default_name, filter_spec, out_file, name_buf, name_cap, out_name_len);
}

slime_io_err_t slime_desktop_file_read(
    slime_desktop_v1_t *ctx, uint64_t fh, uint64_t offset, uint8_t *dst, size_t cap, size_t *out_read
) {
    file_slot_t *f = get_file(ctx, fh);
    if (!f || !out_read || (cap > 0 && !dst)) return f ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    if (f->is_save) return SLIME_IO_ERR_PERMISSION_DENIED;
    if (offset > (uint64_t)LONG_MAX) return SLIME_IO_ERR_INVALID_INPUT;
    if (cap == 0u) { *out_read = 0u; return SLIME_IO_OK; }
    if (f->path) {
        FILE *fp = fopen(f->path, "rb");
        if (!fp) return errno_to_io(errno);
        if (fseek(fp, (long)offset, SEEK_SET) != 0) { int e = errno; fclose(fp); return errno_to_io(e); }
        size_t got = fread(dst, 1u, cap, fp);
        int failed = ferror(fp);
        int e = errno;
        fclose(fp);
        if (failed) return errno_to_io(e ? e : EIO);
        *out_read = got;
        return SLIME_IO_OK;
    }
    if (offset >= (uint64_t)f->mem_len) { *out_read = 0; return SLIME_IO_OK; }
    size_t avail = f->mem_len - (size_t)offset;
    size_t n = cap < avail ? cap : avail;
    if (n > 0) memcpy(dst, f->mem + offset, n);
    *out_read = n;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_file_write(
    slime_desktop_v1_t *ctx, uint64_t fh, const uint8_t *src, size_t len, size_t *out_written
) {
    file_slot_t *f = get_file(ctx, fh);
    if (!f || !out_written || (len > 0 && !src)) return f ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    if (!f->is_save) return SLIME_IO_ERR_PERMISSION_DENIED;
    *out_written = 0u;
    if (f->save_failed) return f->save_error ? f->save_error : SLIME_IO_ERR_IO;
    if (f->path) {
        if (!f->save_started) {
            f->save_started = 1;
            slime_io_err_t e = open_save_temp(ctx, f);
            if (e != SLIME_IO_OK) {
                f->save_failed = 1;
                f->save_error = e;
                return e;
            }
        }
        size_t wrote = 0u;
        slime_io_err_t e = write_all_fd(ctx, f, src, len, &wrote);
        *out_written = wrote;
        if (e != SLIME_IO_OK) {
            save_temp_discard(f);
            f->save_failed = 1;
            f->save_error = e;
        }
        return e;
    }
    f->save_started = 1;
    slime_io_err_t e = pending_append(f, src, len);
    if (e != SLIME_IO_OK) {
        f->save_failed = 1;
        f->save_error = e;
        return e;
    }
    *out_written = len;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_file_close(slime_desktop_v1_t *ctx, uint64_t fh) {
    file_slot_t *f = get_file(ctx, fh);
    if (!f) return SLIME_IO_ERR_STALE_HANDLE;
    slime_io_err_t result = SLIME_IO_OK;
    if (f->is_save && f->save_started) {
        if (f->save_failed) {
            result = f->save_error ? f->save_error : SLIME_IO_ERR_IO;
            save_temp_discard(f);
        } else if (f->path) {
            result = commit_real_save(f);
        } else {
            /* Replay save commits only on close. */
            free(ctx->replay_save_data);
            ctx->replay_save_data = f->pending;
            ctx->replay_save_len = f->pending_len;
            f->pending = NULL;
            f->pending_len = 0u;
            f->pending_cap = 0u;
        }
    }
    if (f->fd >= 0) { (void)SLIME_CLOSE(f->fd); f->fd = -1; }
    uint32_t keep_gen = f->gen;
    file_slot_reset(f);
    f->gen = keep_gen; /* preserve generation for stale-handle checks */
    return result;
}

slime_io_err_t slime_desktop_file_display_name(
    const slime_desktop_v1_t *ctx, uint64_t fh, const char **out_name, size_t *out_len
) {
    file_slot_t *f = get_file((slime_desktop_v1_t *)ctx, fh);
    if (!f) return SLIME_IO_ERR_STALE_HANDLE;
    if (!out_name || !out_len) return SLIME_IO_ERR_INVALID_INPUT;
    const char *name = f->name ? f->name : "";
    *out_name = name;
    *out_len = strlen(name);
    return SLIME_IO_OK;
}

#if defined(SLIME_DESKTOP_TEST_HOOKS)
slime_io_err_t slime_desktop_test_grant_path(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    int is_save,
    const char *path,
    uint64_t *out_file,
    char *name_buf,
    size_t name_cap,
    size_t *out_name_len
) {
    if (!ctx || !path || !out_file) return SLIME_IO_ERR_INVALID_INPUT;
    if (ctx->kind == SLIME_DESKTOP_BACKEND_DENIED) return SLIME_IO_ERR_PERMISSION_DENIED;
    if (!get_win(ctx, win)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = MAX_FILES;
    for (uint32_t i = 0; i < MAX_FILES; i++) {
        if (!ctx->files[i].alive) { slot = i; break; }
    }
    if (slot == MAX_FILES) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    file_slot_t *f = &ctx->files[slot];
    uint32_t next_gen = f->gen + 1u;
    if (next_gen == 0) next_gen = 1u;
    uint32_t keep_gen = next_gen;
    file_slot_reset(f);
    f->gen = keep_gen;
    f->is_save = is_save;
    f->fd = -1;
    f->path = dup_cstr(path);
    const char *base = strrchr(path, '/');
    if (!base) base = strrchr(path, '\\');
    base = base ? base + 1 : path;
    f->name = dup_cstr(base);
    if (!f->path || !f->name) { file_slot_reset(f); return SLIME_IO_ERR_NO_SPACE; }
    f->alive = 1;
    *out_file = make_handle(slot, f->gen);
    if (name_buf && name_cap > 0) {
        size_t n = strlen(f->name);
        size_t wrote = copy_str_utf8(name_buf, name_cap, f->name, n);
        if (out_name_len) *out_name_len = wrote;
    } else if (out_name_len) {
        *out_name_len = strlen(f->name);
    }
    return SLIME_IO_OK;
}
#endif

/* ---------- Stage B: Drawing, Images, Clips, Shaped Text & Capture ---------- */

slime_io_err_t slime_desktop_clear(slime_desktop_v1_t *ctx, uint64_t win, slime_rgba_t c) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        SDL_SetRenderDrawColor(w->sdl_ren, c.r, c.g, c.b, c.a);
        SDL_RenderClear(w->sdl_ren);
        return SLIME_IO_OK;
    }
#endif
    if (ensure_fb(w) != 0) return SLIME_IO_ERR_NO_SPACE;
    size_t count = (size_t)w->pixel_w * (size_t)w->pixel_h;
    for (size_t i = 0; i < count; i++) {
        w->fb[i * 4 + 0] = c.r;
        w->fb[i * 4 + 1] = c.g;
        w->fb[i * 4 + 2] = c.b;
        w->fb[i * 4 + 3] = c.a;
    }
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_fill_rect(
    slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float rw, float rh, float rad, slime_rgba_t c
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) { sdl_fill_rect(w, x, y, rw, rh, rad, c); return SLIME_IO_OK; }
#endif
    sw_fill_rect(w, x, y, rw, rh, rad, c);
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_stroke_rect(
    slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float rw, float rh, float t, float rad, slime_rgba_t c
) {
    (void)rad;
    if (t <= 0.0f) return SLIME_IO_OK;
    slime_io_err_t e;
    if ((e = slime_desktop_fill_rect(ctx, win, x, y, rw, t, 0.0f, c)) != SLIME_IO_OK) return e;
    if ((e = slime_desktop_fill_rect(ctx, win, x, y + rh - t, rw, t, 0.0f, c)) != SLIME_IO_OK) return e;
    if ((e = slime_desktop_fill_rect(ctx, win, x, y + t, t, rh - 2.0f * t, 0.0f, c)) != SLIME_IO_OK) return e;
    return slime_desktop_fill_rect(ctx, win, x + rw - t, y + t, t, rh - 2.0f * t, 0.0f, c);
}

slime_io_err_t slime_desktop_draw_line(
    slime_desktop_v1_t *ctx, uint64_t win, float x0, float y0, float x1, float y1, float thick, slime_rgba_t c
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    float dx = x1 - x0, dy = y1 - y0;
    float len = sqrtf(dx * dx + dy * dy);
    if (len < 1e-4f || thick <= 0.0f) return SLIME_IO_OK;
    float nx = (-dy / len) * (thick * 0.5f);
    float ny = (dx / len) * (thick * 0.5f);
    slime_io_err_t e = slime_desktop_fill_triangle(ctx, win, x0 + nx, y0 + ny, x1 + nx, y1 + ny, x1 - nx, y1 - ny, c);
    if (e != SLIME_IO_OK) return e;
    return slime_desktop_fill_triangle(ctx, win, x0 + nx, y0 + ny, x1 - nx, y1 - ny, x0 - nx, y0 - ny, c);
}

slime_io_err_t slime_desktop_fill_triangle(
    slime_desktop_v1_t *ctx, uint64_t win, float x0, float y0, float x1, float y1, float x2, float y2, slime_rgba_t c
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        float s = w->scale;
        SDL_FColor fc = {c.r / 255.0f, c.g / 255.0f, c.b / 255.0f, c.a / 255.0f};
        SDL_Vertex v[3] = {
            {{x0 * s, y0 * s}, fc, {0.0f, 0.0f}},
            {{x1 * s, y1 * s}, fc, {0.0f, 0.0f}},
            {{x2 * s, y2 * s}, fc, {0.0f, 0.0f}},
        };
        SDL_SetRenderDrawBlendMode(w->sdl_ren, c.a < 255u ? SDL_BLENDMODE_BLEND : SDL_BLENDMODE_NONE);
        SDL_RenderGeometry(w->sdl_ren, NULL, v, 3, NULL, 0);
        return SLIME_IO_OK;
    }
#endif
    sw_fill_tri(w, x0, y0, x1, y1, x2, y2, c);
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_fill_circle(
    slime_desktop_v1_t *ctx, uint64_t win, float cx, float cy, float r, slime_rgba_t c
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        const int segs = 20;
        float s = w->scale;
        SDL_FColor fc = {c.r / 255.0f, c.g / 255.0f, c.b / 255.0f, c.a / 255.0f};
        SDL_Vertex verts[22];
        int idx[20 * 3];
        verts[0].position.x = cx * s;
        verts[0].position.y = cy * s;
        verts[0].color = fc;
        verts[0].tex_coord.x = 0.0f;
        verts[0].tex_coord.y = 0.0f;
        for (int i = 0; i <= segs; i++) {
            float a = (6.2831853f * (float)i) / (float)segs;
            verts[1 + i].position.x = (cx + cosf(a) * r) * s;
            verts[1 + i].position.y = (cy + sinf(a) * r) * s;
            verts[1 + i].color = fc;
            verts[1 + i].tex_coord.x = 0.0f;
            verts[1 + i].tex_coord.y = 0.0f;
        }
        for (int i = 0; i < segs; i++) {
            idx[i * 3 + 0] = 0;
            idx[i * 3 + 1] = 1 + i;
            idx[i * 3 + 2] = 2 + i;
        }
        SDL_SetRenderDrawBlendMode(w->sdl_ren, c.a < 255u ? SDL_BLENDMODE_BLEND : SDL_BLENDMODE_NONE);
        SDL_RenderGeometry(w->sdl_ren, NULL, verts, segs + 2, idx, segs * 3);
        return SLIME_IO_OK;
    }
#endif
    sw_fill_circle(w, cx, cy, r, c);
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_image_create(
    slime_desktop_v1_t *ctx, uint64_t win, const uint8_t *rgba, uint32_t iw, uint32_t ih, uint64_t *out_img
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w || !rgba || iw == 0 || ih == 0 || iw > 16384u || ih > 16384u || !out_img) {
        return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    }
    if ((size_t)ih > (SIZE_MAX / 4u) / (size_t)iw) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    uint32_t slot = MAX_IMAGES;
    for (uint32_t i = 0; i < MAX_IMAGES; i++) {
        if (!w->images[i].alive) { slot = i; break; }
    }
    if (slot == MAX_IMAGES) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    img_slot_t *im = &w->images[slot];
    uint32_t next_gen = im->gen + 1u;
    if (next_gen == 0) next_gen = 1u;
    memset(im, 0, sizeof(*im));
    im->gen = next_gen;
    im->w = iw;
    im->h = ih;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        im->tex = SDL_CreateTexture(w->sdl_ren, SDL_PIXELFORMAT_RGBA32, SDL_TEXTUREACCESS_STATIC, (int)iw, (int)ih);
        if (!im->tex) return SLIME_IO_ERR_IO;
        SDL_UpdateTexture(im->tex, NULL, rgba, (int)(iw * 4u));
        SDL_SetTextureBlendMode(im->tex, SDL_BLENDMODE_BLEND);
        im->alive = 1;
        *out_img = make_handle(slot, im->gen);
        return SLIME_IO_OK;
    }
#endif
    size_t bytes = (size_t)iw * (size_t)ih * 4u;
    im->rgba = (uint8_t *)malloc(bytes);
    if (!im->rgba) return SLIME_IO_ERR_NO_SPACE;
    memcpy(im->rgba, rgba, bytes);
    im->alive = 1;
    *out_img = make_handle(slot, im->gen);
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_image_destroy(slime_desktop_v1_t *ctx, uint64_t win, uint64_t image) {
    win_slot_t *w = get_win(ctx, win);
    img_slot_t *im = get_img(w, image);
    if (!im) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (im->tex) { SDL_DestroyTexture(im->tex); im->tex = NULL; }
#endif
    free(im->rgba);
    im->rgba = NULL;
    im->alive = 0;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_draw_image(
    slime_desktop_v1_t *ctx, uint64_t win, uint64_t image, float dx, float dy, float dw, float dh
) {
    win_slot_t *w = get_win(ctx, win);
    img_slot_t *im = get_img(w, image);
    if (!im) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren && im->tex) {
        float s = w->scale;
        SDL_FRect dst = {dx * s, dy * s, dw * s, dh * s};
        SDL_RenderTexture(w->sdl_ren, im->tex, NULL, &dst);
        return SLIME_IO_OK;
    }
#endif
    if (ensure_fb(w) != 0) return SLIME_IO_ERR_NO_SPACE;
    float s = w->scale;
    int32_t x0 = (int32_t)floorf(dx * s), y0 = (int32_t)floorf(dy * s);
    int32_t pw = (int32_t)ceilf(dw * s), ph = (int32_t)ceilf(dh * s);
    clip_rect_t cl = cur_clip(w);
    for (int32_t yy = 0; yy < ph; yy++) {
        uint32_t sy = (uint32_t)((size_t)yy * im->h / (size_t)(ph > 0 ? ph : 1));
        for (int32_t xx = 0; xx < pw; xx++) {
            uint32_t sx = (uint32_t)((size_t)xx * im->w / (size_t)(pw > 0 ? pw : 1));
            const uint8_t *sp = im->rgba + ((size_t)sy * im->w + sx) * 4u;
            slime_rgba_t c = {sp[0], sp[1], sp[2], sp[3]};
            sw_blend_px(w, x0 + xx, y0 + yy, c, cl);
        }
    }
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_push_clip(
    slime_desktop_v1_t *ctx, uint64_t win, float x, float y, float rw, float rh
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    if (w->clip_depth >= MAX_CLIPS) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    float s = w->scale;
    clip_rect_t next = {
        (int32_t)floorf(x * s),
        (int32_t)floorf(y * s),
        (int32_t)ceilf(rw * s),
        (int32_t)ceilf(rh * s)
    };
    clip_rect_t prev = cur_clip(w);
    int32_t x0 = next.x > prev.x ? next.x : prev.x;
    int32_t y0 = next.y > prev.y ? next.y : prev.y;
    int32_t x1 = (next.x + next.w) < (prev.x + prev.w) ? (next.x + next.w) : (prev.x + prev.w);
    int32_t y1 = (next.y + next.h) < (prev.y + prev.h) ? (next.y + next.h) : (prev.y + prev.h);
    w->clips[w->clip_depth].x = x0;
    w->clips[w->clip_depth].y = y0;
    w->clips[w->clip_depth].w = x1 > x0 ? x1 - x0 : 0;
    w->clips[w->clip_depth].h = y1 > y0 ? y1 - y0 : 0;
    w->clip_depth++;
#if defined(SLIME_HAS_SDL3)
    sdl_apply_clip(w);
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_pop_clip(slime_desktop_v1_t *ctx, uint64_t win) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    if (w->clip_depth > 0) w->clip_depth--;
#if defined(SLIME_HAS_SDL3)
    sdl_apply_clip(w);
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_load_font_memory(
    slime_desktop_v1_t *ctx, const uint8_t *ttf_bytes, size_t len
) {
    if (!ctx || !ttf_bytes || len == 0) return SLIME_IO_ERR_INVALID_INPUT;
    uint8_t *copy = (uint8_t *)malloc(len);
    if (!copy) return SLIME_IO_ERR_NO_SPACE;
    memcpy(copy, ttf_bytes, len);
    free(ctx->font_mem);
    ctx->font_mem = copy;
    ctx->font_mem_len = len;
#if defined(SLIME_HAS_SDL3_TTF)
    for (size_t i = 0; i < ctx->font_count; i++) {
        if (ctx->fonts[i].primary) TTF_CloseFont(ctx->fonts[i].primary);
        if (ctx->fonts[i].fb_arabic) TTF_CloseFont(ctx->fonts[i].fb_arabic);
        if (ctx->fonts[i].fb_cjk) TTF_CloseFont(ctx->fonts[i].fb_cjk);
        if (ctx->fonts[i].fb_emoji) TTF_CloseFont(ctx->fonts[i].fb_emoji);
    }
    ctx->font_count = 0;
#endif
    return SLIME_IO_OK;
}

#if defined(SLIME_HAS_SDL3_TTF) && defined(SLIME_HAS_SDL3)
static uint32_t utf8_decode(const char *s, size_t n, size_t *step) {
    uint8_t b0 = (uint8_t)s[0];
    if (b0 < 0x80u) { *step = 1; return b0; }
    if ((b0 & 0xE0u) == 0xC0u && n >= 2) {
        *step = 2;
        return ((uint32_t)(b0 & 0x1Fu) << 6) | (uint32_t)((uint8_t)s[1] & 0x3Fu);
    }
    if ((b0 & 0xF0u) == 0xE0u && n >= 3) {
        *step = 3;
        return ((uint32_t)(b0 & 0x0Fu) << 12) | ((uint32_t)((uint8_t)s[1] & 0x3Fu) << 6) |
               (uint32_t)((uint8_t)s[2] & 0x3Fu);
    }
    if ((b0 & 0xF8u) == 0xF0u && n >= 4) {
        *step = 4;
        return ((uint32_t)(b0 & 0x07u) << 18) | ((uint32_t)((uint8_t)s[1] & 0x3Fu) << 12) |
               ((uint32_t)((uint8_t)s[2] & 0x3Fu) << 6) | (uint32_t)((uint8_t)s[3] & 0x3Fu);
    }
    *step = 1;
    return 0xFFFDu;
}

static int is_emoji_cp(uint32_t cp) {
    return (cp >= 0x1F000u && cp <= 0x1FAFFu) || (cp >= 0x2600u && cp <= 0x27BFu);
}

static float draw_text_run(
    win_slot_t *w, TTF_Font *font, const char *run, size_t rlen,
    float px_x, float px_y, float target_h, int scale_down, SDL_Color sc
) {
    SDL_Surface *surf = TTF_RenderText_Blended(font, run, rlen, sc);
    if (!surf) return 0.0f;
    float dw = (float)surf->w;
    float dh = (float)surf->h;
    float dy = 0.0f;
    if (scale_down && dh > target_h * 1.15f) {
        float k = target_h / dh;
        dw *= k;
        dh = target_h;
        dy = (target_h - dh) * 0.5f;
    }
    SDL_Texture *tex = SDL_CreateTextureFromSurface(w->sdl_ren, surf);
    if (tex) {
        SDL_SetTextureScaleMode(tex, scale_down ? SDL_SCALEMODE_LINEAR : SDL_SCALEMODE_NEAREST);
        SDL_SetTextureBlendMode(tex, SDL_BLENDMODE_BLEND);
        SDL_FRect dst = {px_x, px_y + dy, dw, dh};
        SDL_RenderTexture(w->sdl_ren, tex, NULL, &dst);
        SDL_DestroyTexture(tex);
    }
    SDL_DestroySurface(surf);
    return dw;
}
#endif

slime_io_err_t slime_desktop_draw_text(
    slime_desktop_v1_t *ctx, uint64_t win, const char *text, size_t len,
    float x, float y, float font_px, slime_rgba_t c, uint32_t flags
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
    if (!text || len == 0) return SLIME_IO_OK;
#if defined(SLIME_HAS_SDL3_TTF) && defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        if (has_rtl_codepoint(text, len)) flags |= SLIME_DESKTOP_TEXT_RTL;
        font_entry_t *fe = get_font(ctx, font_px, w->scale, flags);
        if (!fe) return SLIME_IO_ERR_IO;
        SDL_Color sc = {c.r, c.g, c.b, c.a};
        float pen_x = x * w->scale;
        float pen_y = y * w->scale;
        float target_h = (float)TTF_GetFontHeight(fe->primary);
        if (target_h < font_px * w->scale) target_h = font_px * w->scale;
        size_t pos = 0;
        while (pos < len) {
            size_t step = 1;
            int em = is_emoji_cp(utf8_decode(text + pos, len - pos, &step));
            size_t start = pos;
            pos += step;
            while (pos < len) {
                size_t s2 = 1;
                if (is_emoji_cp(utf8_decode(text + pos, len - pos, &s2)) != em) break;
                pos += s2;
            }
            TTF_Font *f = (em && fe->fb_emoji) ? fe->fb_emoji : fe->primary;
            pen_x += draw_text_run(w, f, text + start, pos - start, pen_x, pen_y, target_h, em, sc);
        }
        return SLIME_IO_OK;
    }
#else
    (void)x; (void)y; (void)font_px; (void)c; (void)flags;
#endif
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_measure_text(
    slime_desktop_v1_t *ctx, uint64_t win, const char *text, size_t len,
    float font_px, uint32_t flags, float *out_w, float *out_h
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w || !out_w || !out_h) return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    if (!text || len == 0) { *out_w = 0.0f; *out_h = font_px; return SLIME_IO_OK; }
#if defined(SLIME_HAS_SDL3_TTF) && defined(SLIME_HAS_SDL3)
    if (has_rtl_codepoint(text, len)) flags |= SLIME_DESKTOP_TEXT_RTL;
    font_entry_t *fe = get_font(ctx, font_px, w->scale, flags);
    if (fe) {
        float target_h = (float)TTF_GetFontHeight(fe->primary);
        if (target_h < font_px * w->scale) target_h = font_px * w->scale;
        float total_w = 0.0f;
        float max_h = 0.0f;
        size_t pos = 0;
        while (pos < len) {
            size_t step = 1;
            int em = is_emoji_cp(utf8_decode(text + pos, len - pos, &step));
            size_t start = pos;
            pos += step;
            while (pos < len) {
                size_t s2 = 1;
                if (is_emoji_cp(utf8_decode(text + pos, len - pos, &s2)) != em) break;
                pos += s2;
            }
            TTF_Font *f = (em && fe->fb_emoji) ? fe->fb_emoji : fe->primary;
            int mw = 0, mh = 0;
            if (TTF_GetStringSize(f, text + start, pos - start, &mw, &mh)) {
                float rw = (float)mw, rh = (float)mh;
                if (em && rh > target_h * 1.15f) {
                    rw *= target_h / rh;
                    rh = target_h;
                }
                total_w += rw;
                if (rh > max_h) max_h = rh;
            }
        }
        *out_w = total_w / w->scale;
        *out_h = (max_h > 0.0f ? max_h : target_h) / w->scale;
        return SLIME_IO_OK;
    }
#else
    (void)flags;
#endif
    size_t scalars = 0;
    for (size_t i = 0; i < len; i++) {
        if (((uint8_t)text[i] & 0xC0u) != 0x80u) scalars++;
    }
    *out_w = (float)scalars * font_px * 0.55f;
    *out_h = font_px * 1.25f;
    return SLIME_IO_OK;
}

slime_io_err_t slime_desktop_capture_rgba(
    slime_desktop_v1_t *ctx, uint64_t win,
    uint32_t *out_pw, uint32_t *out_ph,
    uint8_t *dst, size_t dst_cap, size_t *out_needed
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w || !out_pw || !out_ph || !out_needed) {
        return w ? SLIME_IO_ERR_INVALID_INPUT : SLIME_IO_ERR_STALE_HANDLE;
    }
    *out_pw = w->pixel_w;
    *out_ph = w->pixel_h;
    size_t need = (size_t)w->pixel_w * (size_t)w->pixel_h * 4u;
    *out_needed = need;
    if (!dst || dst_cap < need) return SLIME_IO_ERR_LIMIT_EXCEEDED;
#if defined(SLIME_HAS_SDL3)
    if (w->sdl_ren) {
        SDL_Surface *surf = SDL_RenderReadPixels(w->sdl_ren, NULL);
        if (!surf) return SLIME_IO_ERR_IO;
        SDL_Surface *rgba = surf->format == SDL_PIXELFORMAT_RGBA32
            ? surf : SDL_ConvertSurface(surf, SDL_PIXELFORMAT_RGBA32);
        if (!rgba) { SDL_DestroySurface(surf); return SLIME_IO_ERR_IO; }
        *out_pw = (uint32_t)rgba->w;
        *out_ph = (uint32_t)rgba->h;
        need = (size_t)rgba->w * (size_t)rgba->h * 4u;
        *out_needed = need;
        if (dst_cap < need) {
            if (rgba != surf) SDL_DestroySurface(rgba);
            SDL_DestroySurface(surf);
            return SLIME_IO_ERR_LIMIT_EXCEEDED;
        }
        for (int y = 0; y < rgba->h; y++) {
            memcpy(dst + (size_t)y * (size_t)rgba->w * 4u,
                   (const uint8_t *)rgba->pixels + (size_t)y * (size_t)rgba->pitch,
                   (size_t)rgba->w * 4u);
        }
        if (rgba != surf) SDL_DestroySurface(rgba);
        SDL_DestroySurface(surf);
        return SLIME_IO_OK;
    }
#endif
    if (ensure_fb(w) != 0) return SLIME_IO_ERR_NO_SPACE;
    memcpy(dst, w->fb, need);
    return SLIME_IO_OK;
}

/* ---------- Stage D & F Hooks ---------- */

#if defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
static void on_macos_menu_action(uint64_t item_id, void *userdata) {
    slime_desktop_v1_t *ctx = (slime_desktop_v1_t *)userdata;
    if (!ctx) return;
    slime_desktop_event_t ev;
    memset(&ev, 0, sizeof(ev));
    ev.kind = SLIME_DESKTOP_EV_MENU_ACTION;
    ev.node_id = item_id;
    (void)queue_push(ctx, &ev);
}
#endif

slime_io_err_t slime_desktop_a11y_commit(
    slime_desktop_v1_t *ctx, uint64_t win,
    const slime_desktop_a11y_node_t *nodes, size_t count, uint64_t focus_id
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(SLIME_HAS_A11Y)
    if (!w->a11y) return SLIME_IO_ERR_NOT_SUPPORTED;
    return slime_a11y_commit(w->a11y, nodes, count, focus_id);
#else
    (void)nodes; (void)count; (void)focus_id;
    return SLIME_IO_ERR_NOT_SUPPORTED;
#endif
}

slime_io_err_t slime_desktop_menu_set(
    slime_desktop_v1_t *ctx, uint64_t win,
    const slime_desktop_menu_item_t *items, size_t count
) {
    win_slot_t *w = get_win(ctx, win);
    if (!w) return SLIME_IO_ERR_STALE_HANDLE;
#if defined(__APPLE__) && defined(SLIME_HAS_MACOS_MENU)
    if (ctx->kind != SLIME_DESKTOP_BACKEND_SDL_COCOA) return SLIME_IO_OK;
    slime_io_err_t err = slime_menu_macos_set(items, count, on_macos_menu_action, ctx);
    if (err == SLIME_IO_OK) ctx->owns_macos_menu = (count > 0);
    return err;
#else
    (void)items; (void)count;
    return SLIME_IO_OK;
#endif
}
