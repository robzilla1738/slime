/*
 * Compact Linux x86-64 X11 window host & software triangle/bitmap-text rasterizer.
 * Strict C11 (`-std=c11 -Wall -Wextra -Werror -pedantic`), links only `-lX11`.
 */

#include "slime_window_x11.h"

#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/keysym.h>

#include <stdlib.h>
#include <string.h>

/* Compact built-in 5x7 ASCII font covering printable range 0x20..0x7E. */
/* Each glyph uses 5 vertical columns, LSB = top row (bit 0..6). */
static void glyph_5x7(char c, uint8_t cols[5]) {
    static const uint8_t blank[5] = {0, 0, 0, 0, 0};
    memcpy(cols, blank, 5);
    if (c >= 'a' && c <= 'z') {
        c = (char)(c - 'a' + 'A');
    }
    switch (c) {
        case '0': { const uint8_t g[5] = {0x3E, 0x51, 0x49, 0x45, 0x3E}; memcpy(cols, g, 5); break; }
        case '1': { const uint8_t g[5] = {0x00, 0x42, 0x7F, 0x40, 0x00}; memcpy(cols, g, 5); break; }
        case '2': { const uint8_t g[5] = {0x42, 0x61, 0x51, 0x49, 0x46}; memcpy(cols, g, 5); break; }
        case '3': { const uint8_t g[5] = {0x21, 0x41, 0x45, 0x4B, 0x31}; memcpy(cols, g, 5); break; }
        case '4': { const uint8_t g[5] = {0x18, 0x14, 0x12, 0x7F, 0x10}; memcpy(cols, g, 5); break; }
        case '5': { const uint8_t g[5] = {0x27, 0x45, 0x45, 0x45, 0x39}; memcpy(cols, g, 5); break; }
        case '6': { const uint8_t g[5] = {0x3C, 0x4A, 0x49, 0x49, 0x30}; memcpy(cols, g, 5); break; }
        case '7': { const uint8_t g[5] = {0x01, 0x71, 0x09, 0x05, 0x03}; memcpy(cols, g, 5); break; }
        case '8': { const uint8_t g[5] = {0x36, 0x49, 0x49, 0x49, 0x36}; memcpy(cols, g, 5); break; }
        case '9': { const uint8_t g[5] = {0x06, 0x49, 0x49, 0x29, 0x1E}; memcpy(cols, g, 5); break; }
        case 'A': { const uint8_t g[5] = {0x7E, 0x11, 0x11, 0x11, 0x7E}; memcpy(cols, g, 5); break; }
        case 'B': { const uint8_t g[5] = {0x7F, 0x49, 0x49, 0x49, 0x36}; memcpy(cols, g, 5); break; }
        case 'C': { const uint8_t g[5] = {0x3E, 0x41, 0x41, 0x41, 0x22}; memcpy(cols, g, 5); break; }
        case 'D': { const uint8_t g[5] = {0x7F, 0x41, 0x41, 0x22, 0x1C}; memcpy(cols, g, 5); break; }
        case 'E': { const uint8_t g[5] = {0x7F, 0x49, 0x49, 0x49, 0x41}; memcpy(cols, g, 5); break; }
        case 'F': { const uint8_t g[5] = {0x7F, 0x09, 0x09, 0x09, 0x01}; memcpy(cols, g, 5); break; }
        case 'G': { const uint8_t g[5] = {0x3E, 0x41, 0x49, 0x49, 0x7A}; memcpy(cols, g, 5); break; }
        case 'H': { const uint8_t g[5] = {0x7F, 0x08, 0x08, 0x08, 0x7F}; memcpy(cols, g, 5); break; }
        case 'I': { const uint8_t g[5] = {0x00, 0x41, 0x7F, 0x41, 0x00}; memcpy(cols, g, 5); break; }
        case 'J': { const uint8_t g[5] = {0x20, 0x40, 0x41, 0x3F, 0x01}; memcpy(cols, g, 5); break; }
        case 'K': { const uint8_t g[5] = {0x7F, 0x08, 0x14, 0x22, 0x41}; memcpy(cols, g, 5); break; }
        case 'L': { const uint8_t g[5] = {0x7F, 0x40, 0x40, 0x40, 0x40}; memcpy(cols, g, 5); break; }
        case 'M': { const uint8_t g[5] = {0x7F, 0x02, 0x0C, 0x02, 0x7F}; memcpy(cols, g, 5); break; }
        case 'N': { const uint8_t g[5] = {0x7F, 0x04, 0x08, 0x10, 0x7F}; memcpy(cols, g, 5); break; }
        case 'O': { const uint8_t g[5] = {0x3E, 0x41, 0x41, 0x41, 0x3E}; memcpy(cols, g, 5); break; }
        case 'P': { const uint8_t g[5] = {0x7F, 0x09, 0x09, 0x09, 0x06}; memcpy(cols, g, 5); break; }
        case 'Q': { const uint8_t g[5] = {0x3E, 0x41, 0x51, 0x21, 0x5E}; memcpy(cols, g, 5); break; }
        case 'R': { const uint8_t g[5] = {0x7F, 0x09, 0x19, 0x29, 0x46}; memcpy(cols, g, 5); break; }
        case 'S': { const uint8_t g[5] = {0x46, 0x49, 0x49, 0x49, 0x31}; memcpy(cols, g, 5); break; }
        case 'T': { const uint8_t g[5] = {0x01, 0x01, 0x7F, 0x01, 0x01}; memcpy(cols, g, 5); break; }
        case 'U': { const uint8_t g[5] = {0x3F, 0x40, 0x40, 0x40, 0x3F}; memcpy(cols, g, 5); break; }
        case 'V': { const uint8_t g[5] = {0x1F, 0x20, 0x40, 0x20, 0x1F}; memcpy(cols, g, 5); break; }
        case 'W': { const uint8_t g[5] = {0x3F, 0x40, 0x38, 0x40, 0x3F}; memcpy(cols, g, 5); break; }
        case 'X': { const uint8_t g[5] = {0x63, 0x14, 0x08, 0x14, 0x63}; memcpy(cols, g, 5); break; }
        case 'Y': { const uint8_t g[5] = {0x07, 0x08, 0x70, 0x08, 0x07}; memcpy(cols, g, 5); break; }
        case 'Z': { const uint8_t g[5] = {0x61, 0x51, 0x49, 0x45, 0x43}; memcpy(cols, g, 5); break; }
        case ':': { const uint8_t g[5] = {0x00, 0x36, 0x36, 0x00, 0x00}; memcpy(cols, g, 5); break; }
        case '=': { const uint8_t g[5] = {0x14, 0x14, 0x14, 0x14, 0x14}; memcpy(cols, g, 5); break; }
        case '-': { const uint8_t g[5] = {0x08, 0x08, 0x08, 0x08, 0x08}; memcpy(cols, g, 5); break; }
        case '.': { const uint8_t g[5] = {0x00, 0x60, 0x60, 0x00, 0x00}; memcpy(cols, g, 5); break; }
        case '/': { const uint8_t g[5] = {0x20, 0x10, 0x08, 0x04, 0x02}; memcpy(cols, g, 5); break; }
        case '_': { const uint8_t g[5] = {0x40, 0x40, 0x40, 0x40, 0x40}; memcpy(cols, g, 5); break; }
        case ' ': break;
        default: { const uint8_t g[5] = {0x7F, 0x41, 0x41, 0x41, 0x7F}; memcpy(cols, g, 5); break; }
    }
}

static int is_fin_f(float x) {
    return (x - x) == 0.0f;
}

static double edge_fn(double ax, double ay, double bx, double by, double px, double py) {
    return (px - ax) * (by - ay) - (py - ay) * (bx - ax);
}

void slime_fb_fill_triangle(
    SlimeFrameBuffer *fb,
    float x0, float y0,
    float x1, float y1,
    float x2, float y2,
    uint8_t r, uint8_t g, uint8_t b, uint8_t a
) {
    if (!fb || !fb->pixels || a == 0 || fb->width > 0x7FFFFFFFu || fb->height > 0x7FFFFFFFu) {
        return;
    }
    if (!is_fin_f(x0) || !is_fin_f(y0) || !is_fin_f(x1) || !is_fin_f(y1) || !is_fin_f(x2) || !is_fin_f(y2)) {
        return;
    }
    double dx0 = (double)x0, dy0 = (double)y0;
    double dx1 = (double)x1, dy1 = (double)y1;
    double dx2 = (double)x2, dy2 = (double)y2;
    double area = edge_fn(dx0, dy0, dx1, dy1, dx2, dy2);
    if (area == 0.0 || (area - area) != 0.0) {
        return;
    }
    if (area < 0.0) {
        double tx = dx1, ty = dy1;
        dx1 = dx2; dy1 = dy2;
        dx2 = tx; dy2 = ty;
    }
    double min_x = dx0, max_x = dx0;
    double min_y = dy0, max_y = dy0;
    if (dx1 < min_x) min_x = dx1;
    if (dx2 < min_x) min_x = dx2;
    if (dx1 > max_x) max_x = dx1;
    if (dx2 > max_x) max_x = dx2;
    if (dy1 < min_y) min_y = dy1;
    if (dy2 < min_y) min_y = dy2;
    if (dy1 > max_y) max_y = dy1;
    if (dy2 > max_y) max_y = dy2;

    double fw = (double)fb->width, fh = (double)fb->height;
    if (max_x < 0.0 || max_y < 0.0 || min_x >= fw || min_y >= fh) {
        return;
    }
    if (min_x < 0.0) min_x = 0.0;
    if (min_y < 0.0) min_y = 0.0;
    if (max_x > fw - 1.0) max_x = fw - 1.0;
    if (max_y > fh - 1.0) max_y = fh - 1.0;

    int32_t ix0 = (int32_t)min_x, ix1 = (int32_t)max_x;
    int32_t iy0 = (int32_t)min_y, iy1 = (int32_t)max_y;
    for (int32_t py = iy0; py <= iy1; py++) {
        double cy = (double)py + 0.5;
        for (int32_t px = ix0; px <= ix1; px++) {
            double cx = (double)px + 0.5;
            double w0 = edge_fn(dx1, dy1, dx2, dy2, cx, cy);
            double w1 = edge_fn(dx2, dy2, dx0, dy0, cx, cy);
            double w2 = edge_fn(dx0, dy0, dx1, dy1, cx, cy);
            if (w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0) {
                slime_fb_blend_pixel(fb, px, py, r, g, b, a);
            }
        }
    }
}

void slime_fb_draw_text(
    SlimeFrameBuffer *fb,
    int32_t x, int32_t y,
    const char *text,
    uint32_t scale,
    uint8_t r, uint8_t g, uint8_t b, uint8_t a
) {
    if (!fb || !fb->pixels || !text || scale == 0 || a == 0) {
        return;
    }
    int64_t s = (int64_t)(scale > 16u ? 16u : scale);
    int64_t fw = (int64_t)fb->width;
    int64_t fh = (int64_t)fb->height;
    int64_t cx = (int64_t)x;
    int64_t cy = (int64_t)y;
    for (size_t i = 0; text[i] != '\0'; i++) {
        if (text[i] == '\n') {
            cx = (int64_t)x;
            if (cy < fh) {
                cy += 9 * s;
            }
            continue;
        }
        if (cy + 7 * s > 0 && cy < fh && cx + 5 * s > 0 && cx < fw) {
            uint8_t cols[5];
            glyph_5x7(text[i], cols);
            for (int64_t col = 0; col < 5; col++) {
                for (int64_t row = 0; row < 7; row++) {
                    if ((cols[col] & (1u << row)) != 0) {
                        int64_t gx = cx + col * s;
                        int64_t gy = cy + row * s;
                        if (gx < fw && gy < fh && gx + s > 0 && gy + s > 0) {
                            slime_fb_fill_rect(fb, (int32_t)gx, (int32_t)gy, (int32_t)s, (int32_t)s, r, g, b, a);
                        }
                    }
                }
            }
        }
        if (cx < fw) {
            cx += 6 * s;
        }
    }
}

struct SlimeWindowX11 {
    Display          *dpy;
    int               screen;
    Window            win;
    GC                gc;
    Atom              wm_delete;
    uint8_t          *bgrx_buf;
    size_t            bgrx_cap;
    SlimeWindowStats  stats;
};

static uint32_t map_keysym_to_key_id(KeySym ks) {
    if (ks == XK_Left || ks == XK_a || ks == XK_A) return 1u;
    if (ks == XK_Right || ks == XK_d || ks == XK_D) return 2u;
    if (ks == XK_Up || ks == XK_w || ks == XK_W) return 4u;
    if (ks == XK_space || ks == XK_j || ks == XK_J) return 32u;
    if (ks == XK_Down || ks == XK_s || ks == XK_S) return 5u;
    if (ks == XK_Escape) return 27u;
    return (uint32_t)(ks & 63u);
}

SlimeWindowX11 *slime_win_open(const char *title, uint32_t width, uint32_t height) {
    if (width == 0 || height == 0 || width > 65535u || height > 65535u) {
        return NULL;
    }
    Display *dpy = XOpenDisplay(NULL);
    if (!dpy) {
        return NULL;
    }
    int screen = DefaultScreen(dpy);
    Window root = RootWindow(dpy, screen);
    Window win = XCreateSimpleWindow(
        dpy, root, 0, 0, width, height, 0,
        BlackPixel(dpy, screen), BlackPixel(dpy, screen)
    );
    XStoreName(dpy, win, title ? title : "Slime");
    long mask = ExposureMask | KeyPressMask | KeyReleaseMask |
                ButtonPressMask | ButtonReleaseMask | PointerMotionMask |
                StructureNotifyMask | FocusChangeMask;
    XSelectInput(dpy, win, mask);
    Atom wm_delete = XInternAtom(dpy, "WM_DELETE_WINDOW", False);
    XSetWMProtocols(dpy, win, &wm_delete, 1);
    XMapWindow(dpy, win);
    XFlush(dpy);

    SlimeWindowX11 *w = (SlimeWindowX11 *)calloc(1, sizeof(*w));
    if (!w) {
        XDestroyWindow(dpy, win);
        XCloseDisplay(dpy);
        return NULL;
    }
    w->dpy = dpy;
    w->screen = screen;
    w->win = win;
    w->gc = DefaultGC(dpy, screen);
    w->wm_delete = wm_delete;
    w->stats.focused = 1;
    w->stats.width = width;
    w->stats.height = height;
    return w;
}

void slime_win_close(SlimeWindowX11 *win) {
    if (!win) {
        return;
    }
    free(win->bgrx_buf);
    if (win->dpy) {
        XDestroyWindow(win->dpy, win->win);
        XCloseDisplay(win->dpy);
    }
    free(win);
}

int slime_win_poll_events(SlimeWindowX11 *win, SlimeInput *input, SlimeFrameBuffer *fb) {
    if (!win || !win->dpy) {
        return -1;
    }
    XSync(win->dpy, False);
    while (XPending(win->dpy) > 0) {
        XEvent ev;
        XNextEvent(win->dpy, &ev);
        switch (ev.type) {
            case ClientMessage:
                if ((Atom)ev.xclient.data.l[0] == win->wm_delete) {
                    win->stats.close_requested = 1;
                }
                break;
            case KeyPress: {
                KeySym ks = XLookupKeysym(&ev.xkey, 0);
                uint32_t kid = map_keysym_to_key_id(ks);
                if (input) {
                    slime_input_set_key(input, kid, 1);
                }
                win->stats.key_presses += 1;
                break;
            }
            case KeyRelease: {
                KeySym ks = XLookupKeysym(&ev.xkey, 0);
                uint32_t kid = map_keysym_to_key_id(ks);
                if (input) {
                    slime_input_set_key(input, kid, 0);
                }
                win->stats.key_releases += 1;
                break;
            }
            case MotionNotify:
                if (input) {
                    slime_input_set_pointer(
                        input, (float)ev.xmotion.x, (float)ev.xmotion.y,
                        input->pointer_down, input->pointer_buttons
                    );
                }
                win->stats.pointer_events += 1;
                break;
            case ButtonPress:
                if (input) {
                    slime_input_set_pointer(
                        input, (float)ev.xbutton.x, (float)ev.xbutton.y, 1, ev.xbutton.button
                    );
                }
                win->stats.pointer_events += 1;
                break;
            case ButtonRelease:
                if (input) {
                    slime_input_set_pointer(
                        input, (float)ev.xbutton.x, (float)ev.xbutton.y, 0, 0
                    );
                }
                win->stats.pointer_events += 1;
                break;
            case ConfigureNotify:
                if (ev.xconfigure.width > 0 && ev.xconfigure.height > 0) {
                    uint32_t nw = (uint32_t)ev.xconfigure.width;
                    uint32_t nh = (uint32_t)ev.xconfigure.height;
                    if (nw != win->stats.width || nh != win->stats.height) {
                        win->stats.width = nw;
                        win->stats.height = nh;
                        win->stats.resize_events += 1;
                        if (fb && fb->owns_buffer) {
                            SlimeFrameBuffer next;
                            if (slime_fb_init(&next, nw, nh) == 0) {
                                slime_fb_free(fb);
                                *fb = next;
                            }
                        }
                    }
                }
                break;
            case FocusIn:
                win->stats.focused = 1;
                win->stats.focus_in_events += 1;
                break;
            case FocusOut:
                win->stats.focused = 0;
                win->stats.focus_out_events += 1;
                if (input) {
                    input->keys_down = 0;
                    input->pointer_down = 0;
                }
                break;
            case Expose:
                win->stats.expose_events += 1;
                break;
            default:
                break;
        }
    }
    return win->stats.close_requested ? 0 : 1;
}

int slime_win_present(SlimeWindowX11 *win, const SlimeFrameBuffer *fb) {
    if (!win || !win->dpy || !fb || !fb->pixels || fb->width == 0 || fb->height == 0) {
        return -1;
    }
    if (fb->width > 65535u || fb->height > 65535u) {
        return -1;
    }
    int depth = DefaultDepth(win->dpy, win->screen);
    if (depth != 24 && depth != 32) {
        return -1;
    }
    size_t count = (size_t)fb->width * (size_t)fb->height;
    if (count > (size_t)-1 / 4u) {
        return -1;
    }
    size_t bytes = count * 4u;
    if (bytes > win->bgrx_cap) {
        uint8_t *next = (uint8_t *)realloc(win->bgrx_buf, bytes);
        if (!next) {
            return -1;
        }
        win->bgrx_buf = next;
        win->bgrx_cap = bytes;
    }
    for (size_t i = 0; i < count; i++) {
        const uint8_t *s = fb->pixels + i * 4u;
        uint8_t *d = win->bgrx_buf + i * 4u;
        d[0] = s[2]; /* B */
        d[1] = s[1]; /* G */
        d[2] = s[0]; /* R */
        d[3] = 0xFF;
    }
    XImage *img = XCreateImage(
        win->dpy,
        DefaultVisual(win->dpy, win->screen),
        (unsigned int)DefaultDepth(win->dpy, win->screen),
        ZPixmap,
        0,
        (char *)win->bgrx_buf,
        fb->width,
        fb->height,
        32,
        0
    );
    if (!img) {
        return -1;
    }
    XPutImage(win->dpy, win->win, win->gc, img, 0, 0, 0, 0, fb->width, fb->height);
    img->data = NULL; /* Prevent XDestroyImage from freeing reusable win->bgrx_buf. */
    XDestroyImage(img);
    XFlush(win->dpy);
    win->stats.frames_presented += 1;
    return 0;
}

void slime_win_get_stats(const SlimeWindowX11 *win, SlimeWindowStats *out) {
    if (!win || !out) {
        return;
    }
    *out = win->stats;
}

int slime_win_send_synthetic_key(SlimeWindowX11 *win, uint32_t keysym, int pressed) {
    if (!win || !win->dpy) return -1;
    XKeyEvent ev;
    memset(&ev, 0, sizeof(ev));
    ev.type = pressed ? KeyPress : KeyRelease;
    ev.display = win->dpy;
    ev.window = win->win;
    ev.root = RootWindow(win->dpy, win->screen);
    ev.keycode = XKeysymToKeycode(win->dpy, (KeySym)keysym);
    XSendEvent(win->dpy, win->win, False, pressed ? KeyPressMask : KeyReleaseMask, (XEvent *)&ev);
    XFlush(win->dpy);
    return 0;
}

int slime_win_send_synthetic_resize(SlimeWindowX11 *win, uint32_t width, uint32_t height) {
    if (!win || !win->dpy || width == 0 || height == 0) return -1;
    XConfigureEvent ev;
    memset(&ev, 0, sizeof(ev));
    ev.type = ConfigureNotify;
    ev.display = win->dpy;
    ev.event = win->win;
    ev.window = win->win;
    ev.width = (int)width;
    ev.height = (int)height;
    XSendEvent(win->dpy, win->win, False, StructureNotifyMask, (XEvent *)&ev);
    XFlush(win->dpy);
    return 0;
}

int slime_win_send_synthetic_focus(SlimeWindowX11 *win, int gained) {
    if (!win || !win->dpy) return -1;
    XFocusChangeEvent ev;
    memset(&ev, 0, sizeof(ev));
    ev.type = gained ? FocusIn : FocusOut;
    ev.display = win->dpy;
    ev.window = win->win;
    XSendEvent(win->dpy, win->win, False, FocusChangeMask, (XEvent *)&ev);
    XFlush(win->dpy);
    return 0;
}

int slime_win_send_synthetic_close(SlimeWindowX11 *win) {
    if (!win || !win->dpy) return -1;
    XClientMessageEvent ev;
    memset(&ev, 0, sizeof(ev));
    ev.type = ClientMessage;
    ev.display = win->dpy;
    ev.window = win->win;
    ev.format = 32;
    ev.data.l[0] = (long)win->wm_delete;
    XSendEvent(win->dpy, win->win, False, NoEventMask, (XEvent *)&ev);
    XFlush(win->dpy);
    return 0;
}
