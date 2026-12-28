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

#include "slime_window.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef SlimeWindow SlimeWindowX11;

/* Synthetic X11 event helpers (via XSendEvent) for headless Xvfb CI testing. */
int slime_win_send_synthetic_key(SlimeWindowX11 *win, uint32_t keysym, int pressed);
int slime_win_send_synthetic_resize(SlimeWindowX11 *win, uint32_t width, uint32_t height);
int slime_win_send_synthetic_focus(SlimeWindowX11 *win, int gained);
int slime_win_send_synthetic_close(SlimeWindowX11 *win);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_WINDOW_X11_H */
