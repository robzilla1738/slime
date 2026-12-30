#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
/*
 * Generic C11 Desktop capability bridge matching `contracts/v007_ops.toml`
 * and `slime_desktop_v1.h`.
 *
 * Security (default-deny):
 *   - `SLIME_DESKTOP_REPLAY=<path>` -> offline binary `SLMD` replay provider.
 *   - `SLIME_DESKTOP_HEADLESS=1`    -> virtual screen provider (no OS window).
 *   - `SLIME_GRANT_DESKTOP=1`       -> live SDL3 window (Wayland/X11/Cocoa/Win32).
 *     Optional `SLIME_DESKTOP_RECORD=<path>` records events to an `SLMD` file.
 *     Optional `SLIME_DESKTOP_PREFER_X11=1` / `SLIME_DESKTOP_PREFER_WL=1`.
 *     Optional `SLIME_DESKTOP_SOFTWARE=1`.
 *   - `SLIME_DESKTOP_PROMPT=1` or a Windows Start Menu request -> ask once
 *     for this process. An explicit deny always takes precedence.
 *   - Otherwise                     -> denied provider (`SLIME_IO_ERR_PERMISSION_DENIED`).
 *
 * Only compiled and linked into binaries that actually call `@slime_cap_desktop_*`
 * (zero byte growth for non-window programs).
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_desktop_v1.h"

#if defined(SLIME_HAS_SDL3)
#include <SDL3/SDL_messagebox.h>
#endif

#include <limits.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define MAX_WIN_SLOTS 16

typedef struct {
    char *name;
    char *value;
    slime_desktop_a11y_node_t node;
} staged_a11y_t;

typedef struct {
    char *label;
    char *shortcut;
    slime_desktop_menu_item_t item;
} staged_menu_t;

typedef struct {
    uint64_t              win;
    slime_desktop_event_t last_ev;
    char                 *picked_name;
    staged_a11y_t        *a11y;
    size_t                a11y_len;
    size_t                a11y_cap;
    staged_menu_t        *menu;
    size_t                menu_len;
    size_t                menu_cap;
} win_slot_t;

static slime_desktop_v1_t *s_desktop = NULL;
static pthread_once_t      s_desktop_once = PTHREAD_ONCE_INIT;
static pthread_mutex_t     s_lock = PTHREAD_MUTEX_INITIALIZER;
static win_slot_t          s_slots[MAX_WIN_SLOTS];
static const char         *s_record_path = NULL;
static int                 s_recording = 0;

static slime_rgba_t rgba_from_u32(uint32_t c) {
    slime_rgba_t r;
    r.r = (uint8_t)((c >> 24) & 0xFFu);
    r.g = (uint8_t)((c >> 16) & 0xFFu);
    r.b = (uint8_t)((c >> 8) & 0xFFu);
    r.a = (uint8_t)(c & 0xFFu);
    return r;
}

static int env_truthy(const char *name) {
    const char *v = getenv(name);
    return v && v[0] != '\0' && strcmp(v, "0") != 0;
}

static char *dup_slice_cstr(const uint8_t *ptr, uint64_t len) {
    if (len > (uint64_t)(16u * 1024u * 1024u)) return NULL;
    char *s = (char *)malloc((size_t)len + 1u);
    if (!s) return NULL;
    if (ptr && len > 0u) memcpy(s, ptr, (size_t)len);
    s[len] = '\0';
    return s;
}

static void clear_a11y(win_slot_t *slot) {
    for (size_t i = 0; i < slot->a11y_len; i++) {
        free(slot->a11y[i].name);
        free(slot->a11y[i].value);
    }
    slot->a11y_len = 0;
}

static void clear_menu(win_slot_t *slot) {
    for (size_t i = 0; i < slot->menu_len; i++) {
        free(slot->menu[i].label);
        free(slot->menu[i].shortcut);
    }
    slot->menu_len = 0;
}

static win_slot_t *find_slot(uint64_t win) {
    if (win == 0u) return NULL;
    for (int i = 0; i < MAX_WIN_SLOTS; i++) {
        if (s_slots[i].win == win) return &s_slots[i];
    }
    return NULL;
}

static win_slot_t *alloc_slot(uint64_t win) {
    for (int i = 0; i < MAX_WIN_SLOTS; i++) {
        if (s_slots[i].win == 0u) {
            memset(&s_slots[i], 0, sizeof(s_slots[i]));
            s_slots[i].win = win;
            return &s_slots[i];
        }
    }
    return NULL;
}

static void flush_record_locked(void) {
    if (!s_desktop || !s_recording || !s_record_path) return;
    (void)slime_desktop_record_stop(s_desktop);
    const uint8_t *ptr = NULL;
    size_t len = 0;
    if (slime_desktop_record_bytes(s_desktop, &ptr, &len) == SLIME_IO_OK && ptr && len > 0u) {
        FILE *fp = fopen(s_record_path, "wb");
        if (fp) {
            (void)fwrite(ptr, 1u, len, fp);
            (void)fclose(fp);
        }
    }
    s_recording = 0;
}

static void flush_record_atexit(void) {
    pthread_mutex_lock(&s_lock);
    flush_record_locked();
    pthread_mutex_unlock(&s_lock);
}

static uint8_t *read_all_file(const char *path, size_t *out_len) {
    *out_len = 0;
    FILE *fp = fopen(path, "rb");
    if (!fp) return NULL;
    if (fseek(fp, 0, SEEK_END) != 0) { (void)fclose(fp); return NULL; }
    long sz = ftell(fp);
    if (sz < 0 || sz > 64L * 1024L * 1024L) { (void)fclose(fp); return NULL; }
    if (fseek(fp, 0, SEEK_SET) != 0) { (void)fclose(fp); return NULL; }
    uint8_t *buf = (uint8_t *)malloc((size_t)sz + 1u);
    if (!buf) { (void)fclose(fp); return NULL; }
    size_t got = sz > 0 ? fread(buf, 1u, (size_t)sz, fp) : 0u;
    (void)fclose(fp);
    if (got != (size_t)sz) { free(buf); return NULL; }
    *out_len = got;
    return buf;
}

#if defined(SLIME_HAS_SDL3)
/* SDL_IsMainThread cannot identify a worker before the video subsystem starts.
 * Capture the executable's initial thread before any Slime tasks can spawn. */
static pthread_t desktop_main_thread;
__attribute__((constructor)) static void remember_desktop_thread(void) {
    desktop_main_thread = pthread_self();
}
#endif

static int desktop_granted(void) {
    if (getenv("SLIME_GRANT_DESKTOP")) return env_truthy("SLIME_GRANT_DESKTOP");
#if defined(SLIME_HAS_SDL3)
    int requested = env_truthy("SLIME_DESKTOP_PROMPT");
#if defined(_WIN32)
    /* A Start Menu shortcut can supply arguments but no private environment. */
    requested |= __argc > 1 && strcmp(__argv[1], "--slime-request-desktop") == 0;
#endif
    if (!requested || !pthread_equal(pthread_self(), desktop_main_thread)) return 0;
    const SDL_MessageBoxButtonData buttons[] = {
        {SDL_MESSAGEBOX_BUTTON_RETURNKEY_DEFAULT | SDL_MESSAGEBOX_BUTTON_ESCAPEKEY_DEFAULT,
         0, "Don't Allow"},
        {0, 1, "Allow Once"},
    };
    const SDL_MessageBoxData dialog = {
        .flags = SDL_MESSAGEBOX_INFORMATION,
        .title = "Allow desktop access?",
        .message = "This app can open windows, receive your input and use the clipboard "
                   "until you quit. You choose which files it can open or save.",
        .numbuttons = 2,
        .buttons = buttons,
    };
    int choice = 0;
    return SDL_ShowMessageBox(&dialog, &choice) && choice == 1;
#else
    return 0;
#endif
}

static void init_desktop(void) {
    const char *replay = getenv("SLIME_DESKTOP_REPLAY");
    if (replay && replay[0] != '\0') {
        size_t len = 0;
        uint8_t *buf = read_all_file(replay, &len);
        if (buf && slime_desktop_create_replay(buf, len, &s_desktop) == SLIME_IO_OK) {
            free(buf);
            return;
        }
        free(buf);
        (void)slime_desktop_create_denied(&s_desktop);
        return;
    }
    if (env_truthy("SLIME_DESKTOP_HEADLESS")) {
        if (slime_desktop_create_headless(0u, &s_desktop) == SLIME_IO_OK) {
            return;
        }
    }
    if (desktop_granted()) {
        uint32_t opts = 0u;
        if (env_truthy("SLIME_DESKTOP_PREFER_X11")) opts |= SLIME_DESKTOP_FLAG_PREFER_X11;
        if (env_truthy("SLIME_DESKTOP_PREFER_WL"))  opts |= SLIME_DESKTOP_FLAG_PREFER_WL;
        if (env_truthy("SLIME_DESKTOP_SOFTWARE"))   opts |= SLIME_DESKTOP_FLAG_SOFTWARE;
        if (slime_desktop_create_sdl(opts, &s_desktop) == SLIME_IO_OK) {
            const char *rec = getenv("SLIME_DESKTOP_RECORD");
            if (rec && rec[0] != '\0' && slime_desktop_record_start(s_desktop) == SLIME_IO_OK) {
                char *rec_copy = strdup(rec);
                if (rec_copy) {
                    s_record_path = rec_copy;
                    s_recording = 1;
                    (void)atexit(flush_record_atexit);
                } else {
                    (void)slime_desktop_record_stop(s_desktop);
                }
            }
            return;
        }
    }
    (void)slime_desktop_create_denied(&s_desktop);
}

static slime_desktop_v1_t *cap_desktop(void) {
    (void)pthread_once(&s_desktop_once, init_desktop);
    return s_desktop;
}

void slime_cap_desktop_free_buf(void *p) {
    free(p);
}

int32_t slime_cap_desktop_open(
    const uint8_t *title_ptr, uint64_t title_len,
    uint32_t width, uint32_t height, uint64_t *out_win
) {
    if (!out_win) return SLIME_IO_ERR_INVALID_INPUT;
    *out_win = 0u;
    char *title = dup_slice_cstr(title_ptr, title_len);
    if (!title) return SLIME_IO_ERR_NO_SPACE;
    slime_desktop_v1_t *ctx = cap_desktop();
    uint32_t flags = SLIME_DESKTOP_FLAG_RESIZABLE | SLIME_DESKTOP_FLAG_HIDPI;
    if (env_truthy("SLIME_DESKTOP_SOFTWARE")) flags |= SLIME_DESKTOP_FLAG_SOFTWARE;
    if (env_truthy("SLIME_DESKTOP_HIDDEN"))   flags |= SLIME_DESKTOP_FLAG_HIDDEN;
    uint64_t win = 0u;
    slime_io_err_t err = slime_desktop_open(ctx, title, width, height, flags, &win);
    free(title);
    if (err != SLIME_IO_OK) return (int32_t)err;
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = alloc_slot(win);
    pthread_mutex_unlock(&s_lock);
    if (!slot) {
        (void)slime_desktop_close(ctx, win);
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    *out_win = win;
    return SLIME_IO_OK;
}

int32_t slime_cap_desktop_close(uint64_t win) {
    slime_desktop_v1_t *ctx = cap_desktop();
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (slot) {
        clear_a11y(slot);
        free(slot->a11y);
        clear_menu(slot);
        free(slot->menu);
        free(slot->picked_name);
        memset(slot, 0, sizeof(*slot));
    }
    flush_record_locked();
    pthread_mutex_unlock(&s_lock);
    return (int32_t)slime_desktop_close(ctx, win);
}

int32_t slime_cap_desktop_next_event(uint64_t win, int32_t timeout_ms, uint32_t *out_kind) {
    if (!out_kind) return SLIME_IO_ERR_INVALID_INPUT;
    *out_kind = 0u;
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot_before = find_slot(win);
    if (slot_before) {
        free(slot_before->picked_name);
        slot_before->picked_name = NULL;
    }
    pthread_mutex_unlock(&s_lock);
    slime_desktop_event_t ev;
    memset(&ev, 0, sizeof(ev));
    slime_io_err_t err = slime_desktop_next_event(cap_desktop(), win, timeout_ms, &ev);
    if (err != SLIME_IO_OK) return (int32_t)err;
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (slot) slot->last_ev = ev;
    pthread_mutex_unlock(&s_lock);
    *out_kind = ev.kind;
    return SLIME_IO_OK;
}

uint32_t slime_cap_desktop_event_u32(uint64_t win, uint32_t field) {
    uint32_t val = 0u;
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (slot) {
        const slime_desktop_event_t *e = &slot->last_ev;
        switch (field) {
            case 0u: val = e->modifiers; break;
            case 1u: val = e->keycode; break;
            case 2u: val = e->scancode; break;
            case 3u: val = e->button; break;
            case 4u: val = e->repeat; break;
            case 5u: val = e->width; break;
            case 6u: val = e->height; break;
            case 7u: val = e->pixel_w; break;
            case 8u: val = e->pixel_h; break;
            case 9u: val = (uint32_t)e->sel_start; break;
            case 10u: val = (uint32_t)e->sel_len; break;
            case 11u: val = (uint32_t)(e->node_id & 0xFFFFFFFFu); break;
            case 12u: val = (uint32_t)(e->node_id >> 32); break;
            case 13u: val = (slime_desktop_backend_kind(cap_desktop()) == SLIME_DESKTOP_BACKEND_SDL_COCOA) ? 1u : 0u; break;
            default: val = 0u; break;
        }
    }
    pthread_mutex_unlock(&s_lock);
    return val;
}

float slime_cap_desktop_event_f32(uint64_t win, uint32_t field) {
    float val = 0.0f;
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (slot) {
        const slime_desktop_event_t *e = &slot->last_ev;
        switch (field) {
            case 0u: val = e->x; break;
            case 1u: val = e->y; break;
            case 2u: val = e->dx; break;
            case 3u: val = e->dy; break;
            case 4u: val = e->scale; break;
            default: val = 0.0f; break;
        }
    }
    pthread_mutex_unlock(&s_lock);
    return val;
}

int32_t slime_cap_desktop_event_text(uint64_t win, uint8_t **out_ptr, uint64_t *out_len) {
    if (!out_ptr || !out_len) return SLIME_IO_ERR_INVALID_INPUT;
    *out_ptr = NULL;
    *out_len = 0u;
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (slot && slot->picked_name) {
        size_t n = strlen(slot->picked_name);
        uint8_t *buf = (uint8_t *)malloc(n ? n : 1u);
        if (buf) {
            if (n) memcpy(buf, slot->picked_name, n);
            *out_ptr = buf;
            *out_len = (uint64_t)n;
        }
    } else if (slot && slot->last_ev.text_len > 0u) {
        size_t n = slot->last_ev.text_len;
        if (n >= SLIME_DESKTOP_TEXT_MAX) n = SLIME_DESKTOP_TEXT_MAX - 1u;
        uint8_t *buf = (uint8_t *)malloc(n);
        if (buf) {
            memcpy(buf, slot->last_ev.text, n);
            *out_ptr = buf;
            *out_len = (uint64_t)n;
        }
    }
    pthread_mutex_unlock(&s_lock);
    return SLIME_IO_OK;
}

int32_t slime_cap_desktop_get_size(uint64_t win, uint64_t *out_wh_packed) {
    if (!out_wh_packed) return SLIME_IO_ERR_INVALID_INPUT;
    uint32_t lw = 0u, lh = 0u, pw = 0u, ph = 0u;
    float scale = 1.0f;
    slime_io_err_t err = slime_desktop_get_size(cap_desktop(), win, &lw, &lh, &pw, &ph, &scale);
    if (err != SLIME_IO_OK) return (int32_t)err;
    *out_wh_packed = ((uint64_t)lw << 32) | (uint64_t)lh;
    return SLIME_IO_OK;
}

int32_t slime_cap_desktop_begin_frame(uint64_t win, uint64_t *out_dt_ns) {
    if (!out_dt_ns) return SLIME_IO_ERR_INVALID_INPUT;
    return (int32_t)slime_desktop_begin_frame(cap_desktop(), win, out_dt_ns);
}

int32_t slime_cap_desktop_end_frame(uint64_t win) {
    return (int32_t)slime_desktop_end_frame(cap_desktop(), win);
}

int32_t slime_cap_desktop_clipboard_get(uint64_t win, uint8_t **out_ptr, uint64_t *out_len) {
    if (!out_ptr || !out_len) return SLIME_IO_ERR_INVALID_INPUT;
    *out_ptr = NULL;
    *out_len = 0u;
    size_t cap = 4096u;
    char *buf = (char *)malloc(cap);
    if (!buf) return SLIME_IO_ERR_NO_SPACE;
    size_t got = 0u;
    slime_io_err_t err = slime_desktop_clipboard_get(cap_desktop(), win, buf, cap, &got);
    if (err == SLIME_IO_ERR_LIMIT_EXCEEDED && got > 0u && got <= (size_t)SLIME_DESKTOP_CLIPBOARD_MAX && cap <= got) {
        if (got == SIZE_MAX) { free(buf); return SLIME_IO_ERR_NO_SPACE; }
        char *bigger = (char *)realloc(buf, got + 1u);
        if (!bigger) { free(buf); return SLIME_IO_ERR_NO_SPACE; }
        buf = bigger;
        size_t again = 0u;
        err = slime_desktop_clipboard_get(cap_desktop(), win, buf, got + 1u, &again);
        if (err == SLIME_IO_OK && again <= got) got = again;
    }
    if (err != SLIME_IO_OK) { free(buf); return (int32_t)err; }
    *out_ptr = (uint8_t *)buf;
    *out_len = (uint64_t)got;
    return SLIME_IO_OK;
}

int32_t slime_cap_desktop_clipboard_set(uint64_t win, const uint8_t *ptr, uint64_t len) {
    if (len > (uint64_t)SLIME_DESKTOP_CLIPBOARD_MAX) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    if (len > (uint64_t)SIZE_MAX) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    return (int32_t)slime_desktop_clipboard_set(cap_desktop(), win, (const char *)ptr, (size_t)len);
}

static int32_t dialog_common(
    int is_save, uint64_t win,
    const uint8_t *name_ptr, uint64_t name_len,
    const uint8_t *filt_ptr, uint64_t filt_len,
    uint64_t *out_file
) {
    if (!out_file) return SLIME_IO_ERR_INVALID_INPUT;
    *out_file = 0u;
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (slot) {
        free(slot->picked_name);
        slot->picked_name = NULL;
    }
    pthread_mutex_unlock(&s_lock);
    char *dname = dup_slice_cstr(name_ptr, name_len);
    char *filt = dup_slice_cstr(filt_ptr, filt_len);
    if (!dname || !filt) { free(dname); free(filt); return SLIME_IO_ERR_NO_SPACE; }
    uint64_t fh = 0u;
    slime_io_err_t err = is_save
        ? slime_desktop_save_file_dialog(cap_desktop(), win, dname, filt, &fh, NULL, 0, NULL)
        : slime_desktop_open_file_dialog(cap_desktop(), win, dname, filt, &fh, NULL, 0, NULL);
    free(dname);
    free(filt);
    if (err != SLIME_IO_OK) return (int32_t)err;
    const char *display = NULL;
    size_t display_len = 0u;
    slime_io_err_t nerr = slime_desktop_file_display_name(cap_desktop(), fh, &display, &display_len);
    if (nerr != SLIME_IO_OK || !display) {
        (void)slime_desktop_file_close(cap_desktop(), fh);
        return (int32_t)(nerr != SLIME_IO_OK ? nerr : SLIME_IO_ERR_IO);
    }
    char *dup = (char *)malloc(display_len + 1u);
    if (!dup) {
        (void)slime_desktop_file_close(cap_desktop(), fh);
        return SLIME_IO_ERR_NO_SPACE;
    }
    memcpy(dup, display, display_len);
    dup[display_len] = '\0';
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot2 = find_slot(win);
    if (slot2) {
        free(slot2->picked_name);
        slot2->picked_name = dup;
    } else {
        free(dup);
    }
    pthread_mutex_unlock(&s_lock);
    *out_file = fh;
    return SLIME_IO_OK;
}

int32_t slime_cap_desktop_open_file_dialog(
    uint64_t win, const uint8_t *np, uint64_t nl, const uint8_t *fp, uint64_t fl, uint64_t *out_file
) {
    return dialog_common(0, win, np, nl, fp, fl, out_file);
}

int32_t slime_cap_desktop_save_file_dialog(
    uint64_t win, const uint8_t *np, uint64_t nl, const uint8_t *fp, uint64_t fl, uint64_t *out_file
) {
    return dialog_common(1, win, np, nl, fp, fl, out_file);
}

int32_t slime_cap_desktop_file_read(
    uint64_t fh, uint64_t offset, uint64_t limit, uint8_t **out_ptr, uint64_t *out_len
) {
    if (!out_ptr || !out_len) return SLIME_IO_ERR_INVALID_INPUT;
    *out_ptr = NULL;
    *out_len = 0u;
    if (limit > 64u * 1024u * 1024u) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    size_t cap = (size_t)(limit > 0u ? limit : 1u);
    uint8_t *buf = (uint8_t *)malloc(cap);
    if (!buf) return SLIME_IO_ERR_NO_SPACE;
    size_t got = 0u;
    slime_io_err_t err = slime_desktop_file_read(cap_desktop(), fh, offset, buf, (size_t)limit, &got);
    if (err != SLIME_IO_OK) { free(buf); return (int32_t)err; }
    *out_ptr = buf;
    *out_len = (uint64_t)got;
    return SLIME_IO_OK;
}

int32_t slime_cap_desktop_file_write(
    uint64_t fh, const uint8_t *ptr, uint64_t len, uint64_t *out_written
) {
    if (!out_written) return SLIME_IO_ERR_INVALID_INPUT;
    size_t written = 0u;
    slime_io_err_t err = slime_desktop_file_write(cap_desktop(), fh, ptr, (size_t)len, &written);
    *out_written = (uint64_t)written;
    return (int32_t)err;
}

int32_t slime_cap_desktop_file_close(uint64_t fh) {
    return (int32_t)slime_desktop_file_close(cap_desktop(), fh);
}

int32_t slime_cap_desktop_clear(uint64_t win, uint32_t color) {
    return (int32_t)slime_desktop_clear(cap_desktop(), win, rgba_from_u32(color));
}

int32_t slime_cap_desktop_fill_rect(
    uint64_t win, float x, float y, float w, float h, float radius, uint32_t color
) {
    return (int32_t)slime_desktop_fill_rect(cap_desktop(), win, x, y, w, h, radius, rgba_from_u32(color));
}

int32_t slime_cap_desktop_stroke_rect(
    uint64_t win, float x, float y, float w, float h, float thickness, float radius, uint32_t color
) {
    return (int32_t)slime_desktop_stroke_rect(cap_desktop(), win, x, y, w, h, thickness, radius, rgba_from_u32(color));
}

int32_t slime_cap_desktop_draw_line(
    uint64_t win, float x0, float y0, float x1, float y1, float thickness, uint32_t color
) {
    return (int32_t)slime_desktop_draw_line(cap_desktop(), win, x0, y0, x1, y1, thickness, rgba_from_u32(color));
}

int32_t slime_cap_desktop_fill_circle(
    uint64_t win, float cx, float cy, float radius, uint32_t color
) {
    return (int32_t)slime_desktop_fill_circle(cap_desktop(), win, cx, cy, radius, rgba_from_u32(color));
}

int32_t slime_cap_desktop_push_clip(uint64_t win, float x, float y, float w, float h) {
    return (int32_t)slime_desktop_push_clip(cap_desktop(), win, x, y, w, h);
}

int32_t slime_cap_desktop_pop_clip(uint64_t win) {
    return (int32_t)slime_desktop_pop_clip(cap_desktop(), win);
}

int32_t slime_cap_desktop_draw_text(
    uint64_t win, const uint8_t *ptr, uint64_t len,
    float x, float y, float font_px, uint32_t color, uint32_t flags
) {
    return (int32_t)slime_desktop_draw_text(
        cap_desktop(), win, (const char *)ptr, (size_t)len, x, y, font_px, rgba_from_u32(color), flags);
}

float slime_cap_desktop_text_width(
    uint64_t win, const uint8_t *ptr, uint64_t len, float font_px, uint32_t flags
) {
    float width = 0.0f, height = 0.0f;
    (void)slime_desktop_measure_text(
        cap_desktop(), win, (const char *)ptr, (size_t)len, font_px, flags, &width, &height);
    return width;
}

int32_t slime_cap_desktop_text_input_start(uint64_t win, float x, float y, float w, float h) {
    return (int32_t)slime_desktop_text_input_start(cap_desktop(), win, x, y, w, h);
}

int32_t slime_cap_desktop_text_input_stop(uint64_t win) {
    return (int32_t)slime_desktop_text_input_stop(cap_desktop(), win);
}

void slime_cap_desktop_a11y_begin(uint64_t win) {
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (slot) clear_a11y(slot);
    pthread_mutex_unlock(&s_lock);
}

void slime_cap_desktop_a11y_push(
    uint64_t win, uint64_t id, uint64_t parent_id, uint32_t role, uint32_t flags,
    const uint8_t *name_ptr, uint64_t name_len,
    const uint8_t *val_ptr, uint64_t val_len,
    float x, float y, float w, float h, int32_t sel_start, int32_t sel_end
) {
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (slot) {
        if (slot->a11y_len == slot->a11y_cap) {
            size_t nc = slot->a11y_cap ? slot->a11y_cap * 2u : 32u;
            staged_a11y_t *grown = (staged_a11y_t *)realloc(slot->a11y, nc * sizeof(*grown));
            if (grown) { slot->a11y = grown; slot->a11y_cap = nc; }
        }
        if (slot->a11y_len < slot->a11y_cap) {
            staged_a11y_t *e = &slot->a11y[slot->a11y_len++];
            e->name = dup_slice_cstr(name_ptr, name_len);
            e->value = dup_slice_cstr(val_ptr, val_len);
            e->node.id = id;
            e->node.parent_id = parent_id;
            e->node.role = role;
            e->node.flags = flags;
            e->node.name = e->name ? e->name : "";
            e->node.value = e->value ? e->value : "";
            e->node.x = x;
            e->node.y = y;
            e->node.w = w;
            e->node.h = h;
            e->node.text_sel_start = sel_start;
            e->node.text_sel_end = sel_end;
        }
    }
    pthread_mutex_unlock(&s_lock);
}

int32_t slime_cap_desktop_a11y_commit(uint64_t win, uint64_t focus_id) {
    slime_desktop_v1_t *ctx = cap_desktop();
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (!slot) { pthread_mutex_unlock(&s_lock); return SLIME_IO_ERR_STALE_HANDLE; }
    size_t n = slot->a11y_len;
    slime_desktop_a11y_node_t *flat = NULL;
    if (n > 0u) {
        flat = (slime_desktop_a11y_node_t *)malloc(n * sizeof(*flat));
        if (!flat) { pthread_mutex_unlock(&s_lock); return SLIME_IO_ERR_NO_SPACE; }
        for (size_t i = 0; i < n; i++) flat[i] = slot->a11y[i].node;
    }
    slime_io_err_t err = slime_desktop_a11y_commit(ctx, win, flat, n, focus_id);
    pthread_mutex_unlock(&s_lock);
    free(flat);
    return (int32_t)err;
}

void slime_cap_desktop_menu_begin(uint64_t win) {
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (slot) clear_menu(slot);
    pthread_mutex_unlock(&s_lock);
}

void slime_cap_desktop_menu_push(
    uint64_t win, uint64_t id, uint64_t parent_id,
    const uint8_t *lbl_ptr, uint64_t lbl_len,
    const uint8_t *sc_ptr, uint64_t sc_len,
    uint32_t flags
) {
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (slot) {
        if (slot->menu_len == slot->menu_cap) {
            size_t nc = slot->menu_cap ? slot->menu_cap * 2u : 16u;
            staged_menu_t *grown = (staged_menu_t *)realloc(slot->menu, nc * sizeof(*grown));
            if (grown) { slot->menu = grown; slot->menu_cap = nc; }
        }
        if (slot->menu_len < slot->menu_cap) {
            staged_menu_t *e = &slot->menu[slot->menu_len++];
            e->label = dup_slice_cstr(lbl_ptr, lbl_len);
            e->shortcut = dup_slice_cstr(sc_ptr, sc_len);
            e->item.id = id;
            e->item.parent_id = parent_id;
            e->item.label = e->label ? e->label : "";
            e->item.shortcut = e->shortcut ? e->shortcut : "";
            e->item.flags = flags;
        }
    }
    pthread_mutex_unlock(&s_lock);
}

int32_t slime_cap_desktop_menu_commit(uint64_t win) {
    slime_desktop_v1_t *ctx = cap_desktop();
    pthread_mutex_lock(&s_lock);
    win_slot_t *slot = find_slot(win);
    if (!slot) { pthread_mutex_unlock(&s_lock); return SLIME_IO_ERR_STALE_HANDLE; }
    size_t n = slot->menu_len;
    slime_desktop_menu_item_t *flat = NULL;
    if (n > 0u) {
        flat = (slime_desktop_menu_item_t *)malloc(n * sizeof(*flat));
        if (!flat) { pthread_mutex_unlock(&s_lock); return SLIME_IO_ERR_NO_SPACE; }
        for (size_t i = 0; i < n; i++) flat[i] = slot->menu[i].item;
    }
    slime_io_err_t err = slime_desktop_menu_set(ctx, win, flat, n);
    pthread_mutex_unlock(&s_lock);
    free(flat);
    return (int32_t)err;
}
