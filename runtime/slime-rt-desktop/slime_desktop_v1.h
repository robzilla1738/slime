/*
 * Versioned v1 C11 ABI for Slime native desktop windows, input, recording/replay,
 * clipboard, single-file picker grants, GPU/software 2D drawing & shaped text,
 * accessibility (Stage D), and native menu bar hooks (Stage F).
 *
 * Separate compilation units under `runtime/slime-rt-desktop/` ensure programs
 * that do not request `Desktop` or `--window` never link SDL3, SDL3_ttf, or
 * AccessKit (zero byte growth for non-window binaries).
 *
 * Zero SDL, HarfBuzz, FreeType, or AccessKit headers leak from this header.
 */
#pragma once

#include "../slime-rt-io/slime_io.h"
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SLIME_DESKTOP_V1_ABI_VERSION 1u

#define SLIME_DESKTOP_FLAG_RESIZABLE   (1u << 0)
#define SLIME_DESKTOP_FLAG_HIDPI       (1u << 1)
#define SLIME_DESKTOP_FLAG_SOFTWARE    (1u << 2)
#define SLIME_DESKTOP_FLAG_HIDDEN      (1u << 3)
#define SLIME_DESKTOP_FLAG_NO_VSYNC    (1u << 4)
#define SLIME_DESKTOP_FLAG_PREFER_X11  (1u << 5)
#define SLIME_DESKTOP_FLAG_PREFER_WL   (1u << 6)

#define SLIME_DESKTOP_MOD_SHIFT  (1u << 0)
#define SLIME_DESKTOP_MOD_CTRL   (1u << 1)
#define SLIME_DESKTOP_MOD_ALT    (1u << 2)
#define SLIME_DESKTOP_MOD_GUI    (1u << 3)

#define SLIME_DESKTOP_TEXT_RTL     (1u << 0)
#define SLIME_DESKTOP_TEXT_BOLD    (1u << 1)
#define SLIME_DESKTOP_TEXT_MONO    (1u << 2)
#define SLIME_DESKTOP_TEXT_WRAP    (1u << 3)

#define SLIME_DESKTOP_A11Y_FOCUSED   (1u << 0)
#define SLIME_DESKTOP_A11Y_DISABLED  (1u << 1)
#define SLIME_DESKTOP_A11Y_CHECKED   (1u << 2)
#define SLIME_DESKTOP_A11Y_SELECTED  (1u << 3)
#define SLIME_DESKTOP_A11Y_EXPANDED  (1u << 4)
#define SLIME_DESKTOP_A11Y_MULTILINE (1u << 5)

#define SLIME_DESKTOP_TEXT_MAX 128u
#define SLIME_DESKTOP_RECORD_MAGIC 0x444D4C53u /* "SLMD" little-endian */
/* Supported clipboard text size in UTF-8 bytes (excluding the NUL terminator). */
#define SLIME_DESKTOP_CLIPBOARD_MAX (64u * 1024u * 1024u)

typedef struct slime_desktop_v1 slime_desktop_v1_t;

typedef enum {
    SLIME_DESKTOP_BACKEND_DENIED      = 0,
    SLIME_DESKTOP_BACKEND_HEADLESS    = 1,
    SLIME_DESKTOP_BACKEND_REPLAY      = 2,
    SLIME_DESKTOP_BACKEND_SDL_WAYLAND = 3,
    SLIME_DESKTOP_BACKEND_SDL_X11     = 4,
    SLIME_DESKTOP_BACKEND_SDL_COCOA   = 5,
    SLIME_DESKTOP_BACKEND_SDL_WIN32   = 6
} slime_desktop_backend_t;

typedef enum {
    SLIME_DESKTOP_EV_NONE         = 0,
    SLIME_DESKTOP_EV_FRAME        = 1,
    SLIME_DESKTOP_EV_CLOSE        = 2,
    SLIME_DESKTOP_EV_KEY_DOWN     = 3,
    SLIME_DESKTOP_EV_KEY_UP       = 4,
    SLIME_DESKTOP_EV_TEXT_INPUT   = 5,
    SLIME_DESKTOP_EV_TEXT_EDITING = 6,
    SLIME_DESKTOP_EV_MOUSE_MOVE   = 7,
    SLIME_DESKTOP_EV_MOUSE_DOWN   = 8,
    SLIME_DESKTOP_EV_MOUSE_UP     = 9,
    SLIME_DESKTOP_EV_MOUSE_WHEEL  = 10,
    SLIME_DESKTOP_EV_RESIZE       = 11,
    SLIME_DESKTOP_EV_SCALE        = 12,
    SLIME_DESKTOP_EV_FOCUS_GAINED = 13,
    SLIME_DESKTOP_EV_FOCUS_LOST   = 14,
    SLIME_DESKTOP_EV_CLIPBOARD    = 15,
    SLIME_DESKTOP_EV_DROP_FILE    = 16,
    SLIME_DESKTOP_EV_MENU_ACTION  = 17,
    SLIME_DESKTOP_EV_A11Y_ACTION  = 18
} slime_desktop_ev_kind_t;

typedef enum {
    SLIME_DESKTOP_ROLE_WINDOW    = 1,
    SLIME_DESKTOP_ROLE_LABEL     = 2,
    SLIME_DESKTOP_ROLE_BUTTON    = 3,
    SLIME_DESKTOP_ROLE_TEXT_BOX  = 4,
    SLIME_DESKTOP_ROLE_CHECKBOX  = 5,
    SLIME_DESKTOP_ROLE_DROPDOWN  = 6,
    SLIME_DESKTOP_ROLE_LIST      = 7,
    SLIME_DESKTOP_ROLE_LIST_ITEM = 8,
    SLIME_DESKTOP_ROLE_TABLE     = 9,
    SLIME_DESKTOP_ROLE_TAB       = 10,
    SLIME_DESKTOP_ROLE_MENU      = 11,
    SLIME_DESKTOP_ROLE_MENU_ITEM = 12,
    SLIME_DESKTOP_ROLE_DIALOG    = 13
} slime_desktop_a11y_role_t;

typedef enum {
    SLIME_DESKTOP_A11Y_ACT_CLICK     = 1,
    SLIME_DESKTOP_A11Y_ACT_FOCUS     = 2,
    SLIME_DESKTOP_A11Y_ACT_SET_VALUE = 3,
    SLIME_DESKTOP_A11Y_ACT_TOGGLE    = 4
} slime_desktop_a11y_action_t;

typedef struct {
    uint8_t r;
    uint8_t g;
    uint8_t b;
    uint8_t a;
} slime_rgba_t;

typedef struct {
    uint32_t kind;        /* slime_desktop_ev_kind_t */
    uint32_t modifiers;   /* SLIME_DESKTOP_MOD_* */
    uint32_t keycode;     /* SDL_Keycode-compatible Unicode / special code */
    uint32_t scancode;    /* physical key scancode */
    uint32_t button;      /* mouse button (1=left, 2=middle, 3=right) or a11y action */
    uint32_t repeat;      /* 1 if auto-repeated key press */
    float    x;           /* logical pointer x or window coord */
    float    y;           /* logical pointer y or window coord */
    float    dx;          /* wheel delta x or pointer relative x */
    float    dy;          /* wheel delta y or pointer relative y */
    uint32_t width;       /* logical width on RESIZE */
    uint32_t height;      /* logical height on RESIZE */
    uint32_t pixel_w;     /* physical framebuffer width */
    uint32_t pixel_h;     /* physical framebuffer height */
    float    scale;       /* HiDPI content scale (1.0, 1.5, 2.0, ...) */
    uint64_t dt_ns;       /* elapsed monotonic ns for FRAME */
    uint64_t node_id;     /* target window/menu/a11y node ID */
    int32_t  sel_start;   /* IME preedit selection start (UTF-8 chars) */
    int32_t  sel_len;     /* IME preedit selection length (UTF-8 chars) */
    uint32_t text_len;    /* bytes used in text[] (excl. NUL) */
    char     text[SLIME_DESKTOP_TEXT_MAX]; /* UTF-8 text / IME preedit / drop name / a11y value */
} slime_desktop_event_t;

typedef struct {
    uint64_t    id;
    uint64_t    parent_id;
    uint32_t    role;          /* slime_desktop_a11y_role_t */
    uint32_t    flags;         /* SLIME_DESKTOP_A11Y_* */
    const char *name;          /* REQUIRED non-empty accessible name (UTF-8) */
    const char *value;         /* optional current text/value (UTF-8) */
    float       x;
    float       y;
    float       w;
    float       h;
    int32_t     text_sel_start;
    int32_t     text_sel_end;
} slime_desktop_a11y_node_t;

typedef struct {
    uint64_t    id;
    uint64_t    parent_id;     /* 0 = top-level menu bar entry */
    const char *label;         /* UTF-8 menu label ("" = separator) */
    const char *shortcut;      /* optional e.g. "Cmd+S" / "Ctrl+S" */
    uint32_t    flags;         /* bit 0 = disabled, bit 1 = checked */
} slime_desktop_menu_item_t;

typedef struct {
    uint64_t frames_presented;
    uint64_t events_delivered;
    uint64_t key_events;
    uint64_t text_events;
    uint64_t pointer_events;
    uint64_t resize_events;
    uint64_t last_dt_ns;
    int      software_renderer;
} slime_desktop_stats_t;

/* --- Provider lifecycle (denied by default; zero ambient access) --- */
slime_io_err_t slime_desktop_create_denied(slime_desktop_v1_t **out_ctx);
slime_io_err_t slime_desktop_create_headless(uint32_t options, slime_desktop_v1_t **out_ctx);
slime_io_err_t slime_desktop_create_replay(
    const uint8_t *record_bytes,
    size_t record_len,
    slime_desktop_v1_t **out_ctx);
slime_io_err_t slime_desktop_create_sdl(uint32_t options, slime_desktop_v1_t **out_ctx);
void           slime_desktop_destroy(slime_desktop_v1_t *ctx);

slime_desktop_backend_t slime_desktop_backend_kind(const slime_desktop_v1_t *ctx);
const char             *slime_desktop_backend_name(const slime_desktop_v1_t *ctx);
int                     slime_desktop_is_software(const slime_desktop_v1_t *ctx, uint64_t win);

/* --- Deterministic event/clipboard/picker recording & replay --- */
slime_io_err_t slime_desktop_record_start(slime_desktop_v1_t *ctx);
slime_io_err_t slime_desktop_record_stop(slime_desktop_v1_t *ctx);
slime_io_err_t slime_desktop_record_bytes(
    const slime_desktop_v1_t *ctx,
    const uint8_t **out_ptr,
    size_t *out_len);
slime_io_err_t slime_desktop_replay_push_event(
    slime_desktop_v1_t *ctx,
    const slime_desktop_event_t *ev);
slime_io_err_t slime_desktop_replay_queue_open_file(
    slime_desktop_v1_t *ctx,
    const char *display_name,
    const uint8_t *data,
    size_t len);
slime_io_err_t slime_desktop_replay_queue_save_file(
    slime_desktop_v1_t *ctx,
    const char *display_name);
slime_io_err_t slime_desktop_replay_last_saved(
    const slime_desktop_v1_t *ctx,
    const uint8_t **out_ptr,
    size_t *out_len);

/* --- Window lifecycle & events (logical generation-tagged handles) --- */
slime_io_err_t slime_desktop_open(
    slime_desktop_v1_t *ctx,
    const char *title_utf8,
    uint32_t width,
    uint32_t height,
    uint32_t flags,
    uint64_t *out_win);
slime_io_err_t slime_desktop_close(slime_desktop_v1_t *ctx, uint64_t win);
slime_io_err_t slime_desktop_set_title(slime_desktop_v1_t *ctx, uint64_t win, const char *title_utf8);
slime_io_err_t slime_desktop_get_size(
    const slime_desktop_v1_t *ctx,
    uint64_t win,
    uint32_t *out_logical_w,
    uint32_t *out_logical_h,
    uint32_t *out_pixel_w,
    uint32_t *out_pixel_h,
    float *out_scale);
slime_io_err_t slime_desktop_set_scale(slime_desktop_v1_t *ctx, uint64_t win, float scale);
float          slime_desktop_get_refresh_hz(const slime_desktop_v1_t *ctx, uint64_t win);
slime_io_err_t slime_desktop_get_stats(
    const slime_desktop_v1_t *ctx,
    uint64_t win,
    slime_desktop_stats_t *out_stats);

/* Blocks/sleeps until an event arrives or timeout_ms expires (<0 waits indefinitely, 0 polls). */
slime_io_err_t slime_desktop_next_event(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    int32_t timeout_ms,
    slime_desktop_event_t *out_ev);
slime_io_err_t slime_desktop_text_input_start(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    float x,
    float y,
    float w,
    float h);
slime_io_err_t slime_desktop_text_input_stop(slime_desktop_v1_t *ctx, uint64_t win);

/* --- Frame pacing (real refresh-rate dt_ns & sleep/vsync pacing) --- */
slime_io_err_t slime_desktop_begin_frame(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    uint64_t *out_dt_ns);
slime_io_err_t slime_desktop_end_frame(slime_desktop_v1_t *ctx, uint64_t win);

/* --- Clipboard ---
 * Source text must be complete, valid UTF-8 and at most SLIME_DESKTOP_CLIPBOARD_MAX
 * bytes. On SLIME_IO_ERR_LIMIT_EXCEEDED for a short output buffer, *out_len is
 * the required text byte length (excluding NUL); the destination is untouched
 * until the call succeeds with at least *out_len + 1 bytes. Text above the
 * supported limit or invalid UTF-8 returns SLIME_IO_ERR_LIMIT_EXCEEDED or
 * SLIME_IO_ERR_INVALID_INPUT without a partial write. */
slime_io_err_t slime_desktop_clipboard_get(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    char *dst_utf8,
    size_t dst_cap,
    size_t *out_len);
slime_io_err_t slime_desktop_clipboard_set(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    const char *text_utf8,
    size_t text_len);

/* --- Single-file capability picker (grants ONLY the picked file, no ambient Fs) --- */
slime_io_err_t slime_desktop_open_file_dialog(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    const char *default_name,
    const char *filter_spec,
    uint64_t *out_file,
    char *name_buf,
    size_t name_cap,
    size_t *out_name_len);
slime_io_err_t slime_desktop_save_file_dialog(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    const char *default_name,
    const char *filter_spec,
    uint64_t *out_file,
    char *name_buf,
    size_t name_cap,
    size_t *out_name_len);
slime_io_err_t slime_desktop_file_read(
    slime_desktop_v1_t *ctx,
    uint64_t file_handle,
    uint64_t offset,
    uint8_t *dst,
    size_t cap,
    size_t *out_read);
slime_io_err_t slime_desktop_file_write(
    slime_desktop_v1_t *ctx,
    uint64_t file_handle,
    const uint8_t *src,
    size_t len,
    size_t *out_written);
slime_io_err_t slime_desktop_file_close(slime_desktop_v1_t *ctx, uint64_t file_handle);
/* Full display basename of a granted file, valid until the handle closes. */
slime_io_err_t slime_desktop_file_display_name(
    const slime_desktop_v1_t *ctx,
    uint64_t file_handle,
    const char **out_name,
    size_t *out_len);

#if defined(SLIME_DESKTOP_TEST_HOOKS)
/* Test-only direct path grant (production builds expose only picker grants). */
slime_io_err_t slime_desktop_test_grant_path(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    int is_save,
    const char *path,
    uint64_t *out_file,
    char *name_buf,
    size_t name_cap,
    size_t *out_name_len);
#endif

/* --- Stage B: GPU + software 2D drawing & shaped text (HiDPI-scaled) --- */
slime_io_err_t slime_desktop_clear(slime_desktop_v1_t *ctx, uint64_t win, slime_rgba_t color);
slime_io_err_t slime_desktop_fill_rect(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    float x,
    float y,
    float w,
    float h,
    float radius,
    slime_rgba_t color);
slime_io_err_t slime_desktop_stroke_rect(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    float x,
    float y,
    float w,
    float h,
    float thickness,
    float radius,
    slime_rgba_t color);
slime_io_err_t slime_desktop_draw_line(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    float x0,
    float y0,
    float x1,
    float y1,
    float thickness,
    slime_rgba_t color);
slime_io_err_t slime_desktop_fill_triangle(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    float x0,
    float y0,
    float x1,
    float y1,
    float x2,
    float y2,
    slime_rgba_t color);
slime_io_err_t slime_desktop_fill_circle(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    float cx,
    float cy,
    float radius,
    slime_rgba_t color);

slime_io_err_t slime_desktop_image_create(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    const uint8_t *rgba_pixels,
    uint32_t width,
    uint32_t height,
    uint64_t *out_image);
slime_io_err_t slime_desktop_image_destroy(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    uint64_t image);
slime_io_err_t slime_desktop_draw_image(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    uint64_t image,
    float dx,
    float dy,
    float dw,
    float dh);

slime_io_err_t slime_desktop_push_clip(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    float x,
    float y,
    float w,
    float h);
slime_io_err_t slime_desktop_pop_clip(slime_desktop_v1_t *ctx, uint64_t win);

slime_io_err_t slime_desktop_load_font_memory(
    slime_desktop_v1_t *ctx,
    const uint8_t *ttf_bytes,
    size_t len);
slime_io_err_t slime_desktop_draw_text(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    const char *text_utf8,
    size_t text_len,
    float x,
    float y,
    float font_px,
    slime_rgba_t color,
    uint32_t flags);
slime_io_err_t slime_desktop_measure_text(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    const char *text_utf8,
    size_t text_len,
    float font_px,
    uint32_t flags,
    float *out_w,
    float *out_h);

/* Captures the current physical framebuffer as tightly packed RGBA8888 bytes. */
slime_io_err_t slime_desktop_capture_rgba(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    uint32_t *out_pixel_w,
    uint32_t *out_pixel_h,
    uint8_t *dst_rgba,
    size_t dst_cap,
    size_t *out_needed);

/* --- Stage D: Accessibility tree hook (AccessKit C when SLIME_HAS_ACCESSKIT) --- */
slime_io_err_t slime_desktop_a11y_commit(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    const slime_desktop_a11y_node_t *nodes,
    size_t count,
    uint64_t focus_id);

/* --- Stage F: Native menu bar hook (NSMenu on macOS; std/ui draws on Linux/Windows) --- */
slime_io_err_t slime_desktop_menu_set(
    slime_desktop_v1_t *ctx,
    uint64_t win,
    const slime_desktop_menu_item_t *items,
    size_t count);

#ifdef __cplusplus
}
#endif
