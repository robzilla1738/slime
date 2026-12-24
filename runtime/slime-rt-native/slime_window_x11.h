/*
 * Minimal Linux x86-64 X11 live window host for Slime (Ticket 05).
 *
 * Links directly with system `libX11` (`-lX11`) — zero private third-party libs.
 * Provides:
 *   - Live window creation + `WM_DELETE_WINDOW` orderly shutdown
 *   - Real keyboard/pointer event pumping into `SlimeInput`
 *   - `ConfigureNotify` resize handling (resizes backing `SlimeFrameBuffer`)
 *   - `FocusIn` / `FocusOut` focus tracking
 *   - `Expose` redraw + `XPutImage` RGBA8 -> BGRX/BGRA blit
 *   - Built-in 5x7 ASCII bitmap text renderer (`slime_fb_draw_text`)
 *   - Filled triangle rasterizer (`slime_fb_fill_triangle`)
 */

#ifndef SLIME_WINDOW_X11_H
#define SLIME_WINDOW_X11_H

#include "slime_native_host.h"

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct SlimeWindowX11 SlimeWindowX11;

typedef struct SlimeWindowStats {
    uint64_t key_presses;
    uint64_t key_releases;
    uint64_t pointer_events;
    uint64_t resize_events;
    uint64_t focus_in_events;
    uint64_t focus_out_events;
    uint64_t expose_events;
    uint64_t frames_presented;
    int      focused;
    int      close_requested;
    uint32_t width;
    uint32_t height;
} SlimeWindowStats;

/* Software rasterizer additions (usable headless or with X11 window). */
void slime_fb_fill_triangle(
    SlimeFrameBuffer *fb,
    float x0, float y0,
    float x1, float y1,
    float x2, float y2,
    uint8_t r, uint8_t g, uint8_t b, uint8_t a
);
void slime_fb_draw_text(
    SlimeFrameBuffer *fb,
    int32_t x, int32_t y,
    const char *text,
    uint32_t scale,
    uint8_t r, uint8_t g, uint8_t b, uint8_t a
);

/* Live X11 window lifecycle & event loop. */
SlimeWindowX11 *slime_win_open(const char *title, uint32_t width, uint32_t height);
void            slime_win_close(SlimeWindowX11 *win);
int             slime_win_poll_events(SlimeWindowX11 *win, SlimeInput *input, SlimeFrameBuffer *fb);
int             slime_win_present(SlimeWindowX11 *win, const SlimeFrameBuffer *fb);
void            slime_win_get_stats(const SlimeWindowX11 *win, SlimeWindowStats *out);

/* Synthetic X11 event helpers (via XSendEvent) for headless Xvfb CI testing. */
int slime_win_send_synthetic_key(SlimeWindowX11 *win, uint32_t keysym, int pressed);
int slime_win_send_synthetic_resize(SlimeWindowX11 *win, uint32_t width, uint32_t height);
int slime_win_send_synthetic_focus(SlimeWindowX11 *win, int gained);
int slime_win_send_synthetic_close(SlimeWindowX11 *win);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_WINDOW_X11_H */
