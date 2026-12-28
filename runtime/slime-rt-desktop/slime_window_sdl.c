/*
 * Implements `runtime/slime-rt-native/slime_window.h` on top of
 * `slime_desktop_v1`, replacing `slime_window_x11.c` with unified SDL3
 * Wayland/X11 windowing, real refresh-rate frame pacing (600 frames @ 60 Hz
 * = 10s), and low-CPU idle waiting.
 */
#include "../slime-rt-native/slime_window.h"
#include "slime_desktop_v1.h"

#include <stdlib.h>
#include <string.h>

struct SlimeWindow {
    slime_desktop_v1_t *ctx;
    uint64_t            win;
    uint64_t            image;
    uint32_t            img_w;
    uint32_t            img_h;
    int                 close_requested;
    int                 focused;
    uint32_t            width;
    uint32_t            height;
    uint64_t            frames_presented;
    uint64_t            key_presses;
    uint64_t            key_releases;
    uint64_t            pointer_events;
    uint64_t            resize_events;
    uint64_t            focus_in_events;
    uint64_t            focus_out_events;
};

static uint32_t map_keycode_to_legacy_id(uint32_t keycode) {
    /* SDL_Keycode values for ASCII and arrows (SDLK_LEFT..SDLK_UP = 0x40000050..). */
    switch (keycode) {
        case 0x40000050u: case 'a': case 'A': return 1u;  /* Left */
        case 0x4000004Fu: case 'd': case 'D': return 2u;  /* Right */
        case 0x40000052u: case 'w': case 'W': return 4u;  /* Up */
        case 0x40000051u: case 's': case 'S': return 5u;  /* Down */
        case ' ': case 'j': case 'J':         return 32u; /* Space / fire */
        case 27u:                             return 27u; /* Escape */
        default:                              return keycode & 63u;
    }
}

static slime_desktop_v1_t *g_last_ctx = NULL;

const char *slime_win_backend(void) {
    if (g_last_ctx) return slime_desktop_backend_name(g_last_ctx);
#if defined(SLIME_HAS_SDL3)
    return "sdl3";
#else
    return "headless";
#endif
}

SlimeWindow *slime_win_open(const char *title, uint32_t width, uint32_t height) {
    if (width == 0 || height == 0 || width > 65535u || height > 65535u) return NULL;
    SlimeWindow *w = (SlimeWindow *)calloc(1, sizeof(*w));
    if (!w) return NULL;
    slime_io_err_t err;
#if defined(SLIME_HAS_SDL3)
    err = slime_desktop_create_sdl(SLIME_DESKTOP_FLAG_SOFTWARE, &w->ctx);
#else
    err = slime_desktop_create_headless(SLIME_DESKTOP_FLAG_SOFTWARE, &w->ctx);
#endif
    if (err != SLIME_IO_OK) {
        free(w);
        return NULL;
    }
    err = slime_desktop_open(
        w->ctx,
        title ? title : "Slime App",
        width,
        height,
        SLIME_DESKTOP_FLAG_RESIZABLE | SLIME_DESKTOP_FLAG_SOFTWARE,
        &w->win
    );
    if (err != SLIME_IO_OK) {
        slime_desktop_destroy(w->ctx);
        free(w);
        return NULL;
    }
    g_last_ctx = w->ctx;
    w->focused = 1;
    w->width = width;
    w->height = height;
    return w;
}

void slime_win_close(SlimeWindow *w) {
    if (!w) return;
    if (g_last_ctx == w->ctx) g_last_ctx = NULL;
    if (w->image) (void)slime_desktop_image_destroy(w->ctx, w->win, w->image);
    if (w->win) (void)slime_desktop_close(w->ctx, w->win);
    slime_desktop_destroy(w->ctx);
    free(w);
}

int slime_win_poll_events(SlimeWindow *w, SlimeInput *input, SlimeFrameBuffer *fb) {
    if (!w || !w->ctx) return -1;
    for (;;) {
        slime_desktop_event_t ev;
        slime_io_err_t err = slime_desktop_next_event(w->ctx, w->win, 0, &ev);
        if (err != SLIME_IO_OK) return -1;
        if (ev.kind == SLIME_DESKTOP_EV_NONE) break;
        switch (ev.kind) {
            case SLIME_DESKTOP_EV_CLOSE:
                w->close_requested = 1;
                break;
            case SLIME_DESKTOP_EV_KEY_DOWN:
                w->key_presses++;
                if (input) slime_input_set_key(input, map_keycode_to_legacy_id(ev.keycode), 1);
                break;
            case SLIME_DESKTOP_EV_KEY_UP:
                w->key_releases++;
                if (input) slime_input_set_key(input, map_keycode_to_legacy_id(ev.keycode), 0);
                break;
            case SLIME_DESKTOP_EV_MOUSE_MOVE:
                w->pointer_events++;
                if (input) {
                    slime_input_set_pointer(input, ev.x, ev.y, input->pointer_down, input->pointer_buttons);
                }
                break;
            case SLIME_DESKTOP_EV_MOUSE_DOWN:
                w->pointer_events++;
                if (input) slime_input_set_pointer(input, ev.x, ev.y, 1, ev.button);
                break;
            case SLIME_DESKTOP_EV_MOUSE_UP:
                w->pointer_events++;
                if (input) slime_input_set_pointer(input, ev.x, ev.y, 0, 0);
                break;
            case SLIME_DESKTOP_EV_RESIZE:
                if (ev.width > 0 && ev.height > 0 && (ev.width != w->width || ev.height != w->height)) {
                    w->width = ev.width;
                    w->height = ev.height;
                    w->resize_events++;
                    if (fb && fb->owns_buffer) {
                        SlimeFrameBuffer next;
                        if (slime_fb_init(&next, ev.width, ev.height) == 0) {
                            slime_fb_free(fb);
                            *fb = next;
                        }
                    }
                }
                break;
            case SLIME_DESKTOP_EV_FOCUS_GAINED:
                w->focused = 1;
                w->focus_in_events++;
                break;
            case SLIME_DESKTOP_EV_FOCUS_LOST:
                w->focused = 0;
                w->focus_out_events++;
                if (input) {
                    input->keys_down = 0;
                    input->pointer_down = 0;
                }
                break;
            default:
                break;
        }
    }
    return w->close_requested ? 0 : 1;
}

int slime_win_present(SlimeWindow *w, const SlimeFrameBuffer *fb) {
    if (!w || !fb || !fb->pixels || fb->width == 0 || fb->height == 0) return -1;
    uint64_t dt_ns = 0;
    if (slime_desktop_begin_frame(w->ctx, w->win, &dt_ns) != SLIME_IO_OK) return -1;
    if (w->image) {
        (void)slime_desktop_image_destroy(w->ctx, w->win, w->image);
        w->image = 0;
    }
    if (slime_desktop_image_create(w->ctx, w->win, fb->pixels, fb->width, fb->height, &w->image) != SLIME_IO_OK) {
        return -1;
    }
    w->img_w = fb->width;
    w->img_h = fb->height;
    if (slime_desktop_draw_image(w->ctx, w->win, w->image, 0.0f, 0.0f, (float)w->width, (float)w->height) != SLIME_IO_OK) {
        return -1;
    }
    if (slime_desktop_end_frame(w->ctx, w->win) != SLIME_IO_OK) return -1;
    w->frames_presented++;
    return 0;
}

void slime_win_get_stats(const SlimeWindow *w, SlimeWindowStats *out) {
    if (!out) return;
    memset(out, 0, sizeof(*out));
    if (!w) return;
    out->key_presses = w->key_presses;
    out->key_releases = w->key_releases;
    out->pointer_events = w->pointer_events;
    out->resize_events = w->resize_events;
    out->focus_in_events = w->focus_in_events;
    out->focus_out_events = w->focus_out_events;
    out->frames_presented = w->frames_presented;
    out->focused = w->focused;
    out->close_requested = w->close_requested;
    out->width = w->width;
    out->height = w->height;
}
