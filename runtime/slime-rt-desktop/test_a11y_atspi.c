/*
 * Stage D live AT-SPI2 / Orca probe: opens a real SDL3 window, commits the
 * Notes accessibility tree via `slime_desktop_a11y_commit`, waits for an
 * external screen reader (Orca / pyatspi) to read every control and invoke
 * Save, then prints `A11Y_ATSPI_SAVE_PRESSED` and exits 0.
 *
 * Also asserts unnamed controls are rejected before entering the event loop.
 */
#if !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif
#include "slime_desktop_v1.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

static double mono_secs(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec + (double)ts.tv_nsec * 1e-9;
}

int main(void) {
    slime_desktop_v1_t *ctx = NULL;
    assert(slime_desktop_create_sdl(SLIME_DESKTOP_FLAG_SOFTWARE, &ctx) == SLIME_IO_OK);
    uint64_t win = 0;
    assert(slime_desktop_open(ctx, "SlimeNotes", 640, 480,
                              SLIME_DESKTOP_FLAG_SOFTWARE | SLIME_DESKTOP_FLAG_RESIZABLE,
                              &win) == SLIME_IO_OK);

    /* Confirm unnamed control fails atomically on the live runtime path. */
    slime_desktop_a11y_node_t unnamed[] = {
        { 1, 0, SLIME_DESKTOP_ROLE_WINDOW, 0, "Notes", NULL, 0, 0, 640, 480, -1, -1 },
        { 2, 1, SLIME_DESKTOP_ROLE_BUTTON, 0, "", NULL, 16, 16, 80, 32, -1, -1 },
    };
    assert(slime_desktop_a11y_commit(ctx, win, unnamed, 2, 2) == SLIME_IO_ERR_INVALID_INPUT);

    /* Commit valid Notes accessibility tree. */
    slime_desktop_a11y_node_t nodes[] = {
        { 1, 0, SLIME_DESKTOP_ROLE_WINDOW,    0, "Notes",     NULL,         0,   0, 640, 480, -1, -1 },
        { 2, 1, SLIME_DESKTOP_ROLE_LABEL,     0, "Status",    "Ready",      16,  16, 200,  24, -1, -1 },
        { 3, 1, SLIME_DESKTOP_ROLE_TEXT_BOX,  SLIME_DESKTOP_A11Y_MULTILINE, "Note", "Zoë, 東京", 16, 52, 608, 340, 6, 9 },
        { 4, 1, SLIME_DESKTOP_ROLE_CHECKBOX,  SLIME_DESKTOP_A11Y_CHECKED,   "Word wrap", NULL, 16, 404, 140, 28, -1, -1 },
        { 5, 1, SLIME_DESKTOP_ROLE_BUTTON,    0, "Save",      NULL,         16, 438,  96,  32, -1, -1 },
        { 6, 1, SLIME_DESKTOP_ROLE_BUTTON,    SLIME_DESKTOP_A11Y_DISABLED,  "Delete", NULL, 128, 438, 96, 32, -1, -1 },
    };
    assert(slime_desktop_a11y_commit(ctx, win, nodes, 6, 3) == SLIME_IO_OK);
    assert(slime_desktop_clear(ctx, win, (slime_rgba_t){245, 247, 250, 255}) == SLIME_IO_OK);
    assert(slime_desktop_end_frame(ctx, win) == SLIME_IO_OK);

    puts("A11Y_ATSPI_READY");
    fflush(stdout);

    double deadline = mono_secs() + 15.0;
    int saved = 0;
    while (mono_secs() < deadline) {
        slime_desktop_event_t ev;
        assert(slime_desktop_next_event(ctx, win, 50, &ev) == SLIME_IO_OK);
        if (ev.kind == SLIME_DESKTOP_EV_A11Y_ACTION &&
            ev.node_id == 5 &&
            ev.button == SLIME_DESKTOP_A11Y_ACT_CLICK) {
            saved = 1;
            puts("A11Y_ATSPI_SAVE_PRESSED");
            fflush(stdout);
            break;
        }
        if (ev.kind == SLIME_DESKTOP_EV_CLOSE) break;
    }

    assert(slime_desktop_close(ctx, win) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);
    return saved ? 0 : 1;
}
