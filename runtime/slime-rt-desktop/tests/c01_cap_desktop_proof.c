/* C01 PR-2b proof test covering previously contract-only slime-rt-desktop exports
 * via SLIME_DESKTOP_HEADLESS=1 (no SDL3/X11/Wayland/AppKit window server required). */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_a11y_v1.h"
#include "../slime_desktop_v1.h"
#include "../../slime-rt-native/slime_window.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

extern void slime_cap_desktop_free_buf(void *p);
extern int32_t slime_cap_desktop_open(const uint8_t *t, uint64_t tl, uint32_t w, uint32_t h, uint64_t *out_win);
extern int32_t slime_cap_desktop_close(uint64_t win);
extern int32_t slime_cap_desktop_next_event(uint64_t win, int32_t timeout_ms, uint32_t *out_kind);
extern uint32_t slime_cap_desktop_event_u32(uint64_t win, uint32_t field);
extern float slime_cap_desktop_event_f32(uint64_t win, uint32_t field);
extern int32_t slime_cap_desktop_event_text(uint64_t win, uint8_t **out_ptr, uint64_t *out_len);
extern int32_t slime_cap_desktop_get_size(uint64_t win, uint64_t *out_wh_packed);
extern int32_t slime_cap_desktop_begin_frame(uint64_t win, uint64_t *out_dt_ns);
extern int32_t slime_cap_desktop_end_frame(uint64_t win);
extern int32_t slime_cap_desktop_clipboard_get(uint64_t win, uint8_t **out_ptr, uint64_t *out_len);
extern int32_t slime_cap_desktop_clipboard_set(uint64_t win, const uint8_t *ptr, uint64_t len);
extern int32_t slime_cap_desktop_open_file_dialog(
    uint64_t win, const uint8_t *np, uint64_t nl, const uint8_t *fp, uint64_t fl, uint64_t *out_file);
extern int32_t slime_cap_desktop_save_file_dialog(
    uint64_t win, const uint8_t *np, uint64_t nl, const uint8_t *fp, uint64_t fl, uint64_t *out_file);
extern int32_t slime_cap_desktop_file_read(
    uint64_t fh, uint64_t offset, uint64_t limit, uint8_t **out_ptr, uint64_t *out_len);
extern int32_t slime_cap_desktop_file_write(
    uint64_t fh, const uint8_t *ptr, uint64_t len, uint64_t *out_written);
extern int32_t slime_cap_desktop_file_close(uint64_t fh);
extern int32_t slime_cap_desktop_clear(uint64_t win, uint32_t color);
extern int32_t slime_cap_desktop_fill_rect(uint64_t win, float x, float y, float w, float h, float r, uint32_t c);
extern int32_t slime_cap_desktop_stroke_rect(uint64_t win, float x, float y, float w, float h, float t, float r, uint32_t c);
extern int32_t slime_cap_desktop_draw_line(uint64_t win, float x0, float y0, float x1, float y1, float t, uint32_t c);
extern int32_t slime_cap_desktop_fill_circle(uint64_t win, float cx, float cy, float r, uint32_t c);
extern int32_t slime_cap_desktop_push_clip(uint64_t win, float x, float y, float w, float h);
extern int32_t slime_cap_desktop_pop_clip(uint64_t win);
extern int32_t slime_cap_desktop_draw_text(
    uint64_t win, const uint8_t *ptr, uint64_t len, float x, float y, float font_px, uint32_t color, uint32_t flags);
extern float slime_cap_desktop_text_width(
    uint64_t win, const uint8_t *ptr, uint64_t len, float font_px, uint32_t flags);
extern int32_t slime_cap_desktop_text_input_start(uint64_t win, float x, float y, float w, float h);
extern int32_t slime_cap_desktop_text_input_stop(uint64_t win);
extern void slime_cap_desktop_a11y_begin(uint64_t win);
extern void slime_cap_desktop_a11y_push(
    uint64_t win, uint64_t id, uint64_t parent_id, uint32_t role, uint32_t flags,
    const uint8_t *np, uint64_t nl, const uint8_t *vp, uint64_t vl,
    float x, float y, float w, float h, int32_t sel_start, int32_t sel_end);
extern int32_t slime_cap_desktop_a11y_commit(uint64_t win, uint64_t focus_id);
extern void slime_cap_desktop_menu_begin(uint64_t win);
extern void slime_cap_desktop_menu_push(
    uint64_t win, uint64_t id, uint64_t parent_id,
    const uint8_t *lp, uint64_t ll, const uint8_t *sp, uint64_t sl, uint32_t flags);
extern int32_t slime_cap_desktop_menu_commit(uint64_t win);

static void test_direct_desktop_and_a11y(void) {
    slime_desktop_v1_t *ctx = NULL;
    assert(slime_desktop_create_headless(0u, &ctx) == SLIME_IO_OK && ctx != NULL);
    assert(slime_desktop_backend_kind(ctx) == SLIME_DESKTOP_BACKEND_HEADLESS);
    assert(slime_desktop_backend_kind(NULL) == SLIME_DESKTOP_BACKEND_DENIED);

    uint64_t win = 0u;
    assert(slime_desktop_open(ctx, "Direct", 320u, 200u, 0u, &win) == SLIME_IO_OK);
    assert(slime_desktop_is_software(ctx, win) == 1);
    assert(slime_desktop_set_title(ctx, win, "Renamed") == SLIME_IO_OK);
    assert(slime_desktop_set_title(ctx, 0xDEADBEEFULL, "Bad") == SLIME_IO_ERR_STALE_HANDLE);

    slime_rgba_t red = { 255u, 0u, 0u, 255u };
    uint64_t dt = 0u;
    assert(slime_desktop_begin_frame(ctx, win, &dt) == SLIME_IO_OK);
    assert(slime_desktop_clear(ctx, win, (slime_rgba_t){ 0u, 0u, 0u, 255u }) == SLIME_IO_OK);
    assert(slime_desktop_fill_circle(ctx, win, 50.0f, 50.0f, 20.0f, red) == SLIME_IO_OK);
    assert(slime_desktop_fill_triangle(ctx, win, 10.0f, 10.0f, 60.0f, 10.0f, 10.0f, 60.0f, red) == SLIME_IO_OK);
    assert(slime_desktop_end_frame(ctx, win) == SLIME_IO_OK);

    assert(slime_desktop_load_font_memory(NULL, NULL, 0u) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_desktop_load_font_memory(ctx, NULL, 0u) == SLIME_IO_ERR_INVALID_INPUT);
    const uint8_t font_bytes_a[4] = { 0u, 1u, 0u, 0u };
    const uint8_t font_bytes_b[8] = { 'O', 'T', 'T', 'O', 0u, 1u, 0u, 0u };
    assert(slime_desktop_load_font_memory(ctx, font_bytes_a, sizeof(font_bytes_a)) == SLIME_IO_OK);
    assert(slime_desktop_load_font_memory(ctx, font_bytes_b, sizeof(font_bytes_b)) == SLIME_IO_OK);

    slime_desktop_menu_item_t items[2] = {
        { 1u, 0u, "File", NULL, 0u },
        { 2u, 1u, "Open", "Ctrl+O", 0u },
    };
    assert(slime_desktop_menu_set(ctx, win, items, 2u) == SLIME_IO_OK);
    assert(slime_desktop_menu_set(ctx, 0xDEADBEEFULL, items, 2u) == SLIME_IO_ERR_STALE_HANDLE);

    assert(slime_desktop_close(ctx, win) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);

    slime_a11y_v1_t *a11y = NULL;
    assert(slime_a11y_create(&a11y) == SLIME_IO_OK && a11y != NULL);
    int dummy_native = 0;
    assert(slime_a11y_attach_macos_view(NULL, NULL) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_a11y_attach_macos_view(a11y, NULL) == SLIME_IO_ERR_INVALID_INPUT);
#if !(defined(SLIME_HAS_ACCESSKIT) && defined(__APPLE__) && defined(ACCESSKIT_MACOS))
    assert(slime_a11y_attach_macos_view(a11y, &dummy_native) == SLIME_IO_ERR_NOT_SUPPORTED);
#endif
    assert(slime_a11y_attach_windows_hwnd(NULL, NULL) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_a11y_attach_windows_hwnd(a11y, NULL) == SLIME_IO_ERR_INVALID_INPUT);
#if !(defined(SLIME_HAS_ACCESSKIT) && defined(_WIN32))
    assert(slime_a11y_attach_windows_hwnd(a11y, &dummy_native) == SLIME_IO_ERR_NOT_SUPPORTED);
#endif
    (void)dummy_native;
    slime_desktop_a11y_node_t nodes[2] = {
        { 1u, 0u, SLIME_DESKTOP_ROLE_WINDOW, 0u, "Win", "", 0, 0, 320, 200, 0, 0 },
        { 2u, 1u, SLIME_DESKTOP_ROLE_BUTTON, 0u, "Save", "", 10, 10, 80, 30, 0, 0 },
    };
    assert(slime_a11y_commit(a11y, nodes, 2u, 2u) == SLIME_IO_OK);
    assert(slime_a11y_dispatch_action(a11y, 999u, SLIME_DESKTOP_A11Y_ACT_CLICK, NULL) == SLIME_IO_ERR_NOT_FOUND);
    assert(slime_a11y_dispatch_action(a11y, 2u, SLIME_DESKTOP_A11Y_ACT_CLICK, NULL) == SLIME_IO_OK);
    slime_desktop_event_t ev;
    assert(slime_a11y_pop_action(a11y, &ev) == 1 && ev.node_id == 2u);
    slime_a11y_destroy(a11y);
}

static void test_cap_desktop_headless(void) {
    assert(setenv("SLIME_DESKTOP_HEADLESS", "1", 1) == 0);
    unsetenv("SLIME_DESKTOP_REPLAY");
    unsetenv("SLIME_DESKTOP_RECORD");

    uint64_t win = 0u;
    assert(slime_cap_desktop_open((const uint8_t *)"Cap", 3u, 240u, 160u, &win) == SLIME_IO_OK && win != 0u);

    uint64_t wh = 0u;
    assert(slime_cap_desktop_get_size(win, &wh) == SLIME_IO_OK);
    assert((uint32_t)(wh >> 32) == 240u && (uint32_t)(wh & 0xFFFFFFFFu) == 160u);
    assert(slime_cap_desktop_get_size(win, NULL) == SLIME_IO_ERR_INVALID_INPUT);

    uint64_t dt = 0u;
    assert(slime_cap_desktop_begin_frame(win, &dt) == SLIME_IO_OK);
    assert(slime_cap_desktop_clear(win, 0x102030FFu) == SLIME_IO_OK);
    assert(slime_cap_desktop_push_clip(win, 0, 0, 200, 120) == SLIME_IO_OK);
    assert(slime_cap_desktop_fill_rect(win, 10, 10, 80, 40, 4, 0xFFFFFFFFu) == SLIME_IO_OK);
    assert(slime_cap_desktop_stroke_rect(win, 10, 10, 80, 40, 2, 4, 0xFF0000FFu) == SLIME_IO_OK);
    assert(slime_cap_desktop_draw_line(win, 0, 0, 100, 80, 1, 0x00FF00FFu) == SLIME_IO_OK);
    assert(slime_cap_desktop_fill_circle(win, 60, 60, 12, 0x0000FFFFu) == SLIME_IO_OK);
    assert(slime_cap_desktop_draw_text(win, (const uint8_t *)"hi", 2u, 12, 12, 14, 0xFFFFFFFFu, 0u) == SLIME_IO_OK);
    float tw = slime_cap_desktop_text_width(win, (const uint8_t *)"hi", 2u, 14, 0u);
    assert(tw > 0.0f);
    assert(slime_cap_desktop_pop_clip(win) == SLIME_IO_OK);
    assert(slime_cap_desktop_end_frame(win) == SLIME_IO_OK);

    assert(slime_cap_desktop_text_input_start(win, 10, 10, 100, 24) == SLIME_IO_OK);
    assert(slime_cap_desktop_text_input_stop(win) == SLIME_IO_OK);

    uint32_t kind = 99u;
    assert(slime_cap_desktop_next_event(win, 0, &kind) == SLIME_IO_OK && kind == SLIME_DESKTOP_EV_NONE);
    assert(slime_cap_desktop_event_u32(win, 15u) == SLIME_DESKTOP_QUEUE_MAX);
    assert(slime_cap_desktop_event_u32(0xDEADBEEFULL, 15u) == 0u);
    assert(slime_cap_desktop_event_f32(win, 0u) == 0.0f);
    uint8_t *etext = NULL;
    uint64_t elen = 0u;
    assert(slime_cap_desktop_event_text(win, &etext, &elen) == SLIME_IO_OK);
    slime_cap_desktop_free_buf(etext);
    slime_cap_desktop_free_buf(NULL);

    /* Dialog & file handle stale/null guards (no interactive picker in headless). */
    uint64_t fh = 0u;
    assert(slime_cap_desktop_open_file_dialog(win, NULL, 0, NULL, 0, NULL) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_cap_desktop_save_file_dialog(win, NULL, 0, NULL, 0, NULL) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_cap_desktop_open_file_dialog(win, (const uint8_t *)"a.txt", 5, NULL, 0, &fh) != SLIME_IO_OK);
    assert(slime_cap_desktop_save_file_dialog(win, (const uint8_t *)"a.txt", 5, NULL, 0, &fh) != SLIME_IO_OK);
    uint8_t *fbuf = NULL;
    uint64_t flen = 0u, fw = 0u;
    assert(slime_cap_desktop_file_read(0xDEADBEEFULL, 0u, 16u, &fbuf, &flen) == SLIME_IO_ERR_STALE_HANDLE);
    assert(slime_cap_desktop_file_write(0xDEADBEEFULL, (const uint8_t *)"x", 1u, &fw) == SLIME_IO_ERR_STALE_HANDLE);
    assert(slime_cap_desktop_file_close(0xDEADBEEFULL) == SLIME_IO_ERR_STALE_HANDLE);

    slime_cap_desktop_a11y_begin(win);
    slime_cap_desktop_a11y_push(
        win, 1u, 0u, SLIME_DESKTOP_ROLE_WINDOW, 0u,
        (const uint8_t *)"Root", 4u, NULL, 0u, 0, 0, 240, 160, 0, 0);
    assert(slime_cap_desktop_a11y_commit(win, 1u) == SLIME_IO_OK);
    assert(slime_cap_desktop_a11y_commit(0xDEADBEEFULL, 1u) == SLIME_IO_ERR_STALE_HANDLE);

    slime_cap_desktop_menu_begin(win);
    slime_cap_desktop_menu_push(
        win, 1u, 0u, (const uint8_t *)"File", 4u, NULL, 0u, 0u);
    assert(slime_cap_desktop_menu_commit(win) == SLIME_IO_OK);
    assert(slime_cap_desktop_menu_commit(0xDEADBEEFULL) == SLIME_IO_ERR_STALE_HANDLE);

    assert(slime_cap_desktop_close(win) == SLIME_IO_OK);
    assert(slime_cap_desktop_close(win) == SLIME_IO_ERR_STALE_HANDLE);
}

static void test_win_headless(void) {
    assert(slime_win_backend() != NULL && slime_win_backend()[0] != '\0');
    assert(slime_win_open("bad", 0u, 100u) == NULL);
    SlimeWindow *w = slime_win_open("C01Win", 160u, 120u);
    assert(w != NULL);
    SlimeWindowStats st;
    memset(&st, 0, sizeof(st));
    slime_win_get_stats(NULL, &st);
    slime_win_get_stats(w, &st);
    assert(st.width == 160u && st.height == 120u && st.frames_presented == 0u);
    SlimeInput in;
    slime_input_init(&in);
    SlimeFrameBuffer fb;
    assert(slime_fb_init(&fb, 160u, 120u) == 0);
    slime_fb_clear(&fb, 12u, 34u, 56u, 255u);
    assert(slime_win_present(NULL, &fb) == -1);
    assert(slime_win_present(w, &fb) == 0);
    assert(slime_win_poll_events(NULL, &in, &fb) == -1);
    assert(slime_win_poll_events(w, &in, &fb) >= 0);
    slime_win_get_stats(w, &st);
    assert(st.frames_presented == 1u);
    slime_fb_free(&fb);
    slime_win_close(NULL);
    slime_win_close(w);
}

int main(void) {
    test_direct_desktop_and_a11y();
    test_cap_desktop_headless();
    test_win_headless();
    printf("ALL c01_cap_desktop_proof checks passed.\n");
    return 0;
}
