/*
 * Stage A + Stage B C11 test suite for `slime_desktop_v1`.
 * Modes:
 *   (default)       denied, single-file picker, SLMD record/replay, software draw/clip
 *   --live          real SDL3 event test ("Zoë, 東京", click, resize, close)
 *   --idle          2s idle sleep CPU check (< 0.5% of a core)
 *   --pace          600-frame @ 60 Hz pacing test (~10.0s)
 *   --golden <dir>  render English/French/Arabic RTL/Japanese/emoji at 100/150/200% RGBA/PPM
 *   --list10k       10,000-row scrolling list benchmark (assert >= 60 fps)
 */
#if !defined(_POSIX_C_SOURCE) && !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_desktop_v1.h"

#include <assert.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#if defined(SLIME_HAS_SDL3)
#include <SDL3/SDL.h>
#endif

static double mono_secs(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec + (double)ts.tv_nsec * 1e-9;
}

static double cpu_secs(void) {
    struct timespec ts;
    clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &ts);
    return (double)ts.tv_sec + (double)ts.tv_nsec * 1e-9;
}

static void test_core_contract(void) {
    /* 1. Default deny */
    slime_desktop_v1_t *denied = NULL;
    assert(slime_desktop_create_denied(&denied) == SLIME_IO_OK);
    uint64_t w = 0, fh = 0;
    assert(slime_desktop_open(denied, "Nope", 640, 480, 0, &w) == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_desktop_open_file_dialog(denied, 1, "a", NULL, &fh, NULL, 0, NULL) == SLIME_IO_ERR_PERMISSION_DENIED);
    slime_desktop_destroy(denied);

    /* 2. Headless + record + single-file grant + stale handle checks */
    slime_desktop_v1_t *ctx = NULL;
    assert(slime_desktop_create_headless(0, &ctx) == SLIME_IO_OK);
    assert(slime_desktop_open(ctx, "Notes", 320, 200, SLIME_DESKTOP_FLAG_RESIZABLE, &w) == SLIME_IO_OK);
    assert(slime_desktop_record_start(ctx) == SLIME_IO_OK);

    slime_desktop_event_t ev;
    memset(&ev, 0, sizeof(ev));
    ev.kind = SLIME_DESKTOP_EV_TEXT_INPUT;
    const char *sample = "Zo\xC3\xAB, \xE6\x9D\xB1\xE4\xBA\xAC"; /* "Zoë, 東京" */
    memcpy(ev.text, sample, strlen(sample));
    ev.text_len = (uint32_t)strlen(sample);
    assert(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK);

    memset(&ev, 0, sizeof(ev));
    ev.kind = SLIME_DESKTOP_EV_MOUSE_DOWN;
    ev.button = 1; ev.x = 42.0f; ev.y = 17.0f;
    assert(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK);

    memset(&ev, 0, sizeof(ev));
    ev.kind = SLIME_DESKTOP_EV_RESIZE;
    ev.width = 480; ev.height = 300;
    assert(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK);

    memset(&ev, 0, sizeof(ev));
    ev.kind = SLIME_DESKTOP_EV_CLOSE;
    assert(slime_desktop_replay_push_event(ctx, &ev) == SLIME_IO_OK);

    char got_text[128] = {0};
    int clicks = 0, resizes = 0, closes = 0;
    for (int i = 0; i < 4; i++) {
        slime_desktop_event_t out;
        assert(slime_desktop_next_event(ctx, w, 0, &out) == SLIME_IO_OK);
        if (out.kind == SLIME_DESKTOP_EV_TEXT_INPUT) memcpy(got_text, out.text, out.text_len);
        if (out.kind == SLIME_DESKTOP_EV_MOUSE_DOWN) clicks++;
        if (out.kind == SLIME_DESKTOP_EV_RESIZE) resizes++;
        if (out.kind == SLIME_DESKTOP_EV_CLOSE) closes++;
    }
    assert(strcmp(got_text, sample) == 0);
    assert(clicks == 1 && resizes == 1 && closes == 1);
    assert(slime_desktop_record_stop(ctx) == SLIME_IO_OK);

    /* Scoped single-file picker */
    const uint8_t payload[] = "note-body-123";
    assert(slime_desktop_replay_queue_open_file(ctx, "note.txt", payload, sizeof(payload) - 1) == SLIME_IO_OK);
    char name[64] = {0};
    size_t nlen = 0, rlen = 0, wlen = 0;
    assert(slime_desktop_open_file_dialog(ctx, w, "note.txt", NULL, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK);
    assert(strcmp(name, "note.txt") == 0);
    uint8_t buf[32] = {0};
    assert(slime_desktop_file_read(ctx, fh, 0, NULL, 8, &rlen) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_desktop_file_read(ctx, fh, (uint64_t)LONG_MAX + 1u, buf, sizeof(buf), &rlen) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_desktop_file_read(ctx, fh, 0, buf, sizeof(buf), &rlen) == SLIME_IO_OK);
    assert(rlen == sizeof(payload) - 1 && memcmp(buf, payload, rlen) == 0);
    assert(slime_desktop_file_write(ctx, fh, payload, 4, &wlen) == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK);
    assert(slime_desktop_file_read(ctx, fh, 0, buf, sizeof(buf), &rlen) == SLIME_IO_ERR_STALE_HANDLE);

    assert(slime_desktop_replay_queue_save_file(ctx, "out.txt") == SLIME_IO_OK);
    assert(slime_desktop_save_file_dialog(ctx, w, "out.txt", NULL, &fh, name, sizeof(name), &nlen) == SLIME_IO_OK);
    assert(slime_desktop_file_read(ctx, fh, 0, buf, sizeof(buf), &rlen) == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_desktop_file_write(ctx, fh, NULL, 4, &wlen) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_desktop_file_write(ctx, fh, payload, sizeof(payload) - 1, &wlen) == SLIME_IO_OK);
    assert(slime_desktop_file_close(ctx, fh) == SLIME_IO_OK);
    const uint8_t *saved = NULL; size_t saved_len = 0;
    assert(slime_desktop_replay_last_saved(ctx, &saved, &saved_len) == SLIME_IO_OK);
    assert(saved_len == sizeof(payload) - 1 && memcmp(saved, payload, saved_len) == 0);

    /* Clipboard */
    assert(slime_desktop_clipboard_set(ctx, w, sample, strlen(sample)) == SLIME_IO_OK);
    char cb[128] = {0}; size_t cblen = 0;
    assert(slime_desktop_clipboard_get(ctx, w, cb, sizeof(cb), &cblen) == SLIME_IO_OK);
    assert(strcmp(cb, sample) == 0);

    /* Software drawing + clip + capture */
    slime_rgba_t bg = {16, 20, 28, 255}, fg = {0, 182, 255, 255};
    assert(slime_desktop_clear(ctx, w, bg) == SLIME_IO_OK);
    assert(slime_desktop_push_clip(ctx, w, 10, 10, 40, 40) == SLIME_IO_OK);
    assert(slime_desktop_fill_rect(ctx, w, 0, 0, 100, 100, 6, fg) == SLIME_IO_OK);
    assert(slime_desktop_pop_clip(ctx, w) == SLIME_IO_OK);
    uint32_t pw = 0, ph = 0; size_t need = 0;
    uint8_t *px = (uint8_t *)malloc(320u * 200u * 4u);
    assert(slime_desktop_capture_rgba(ctx, w, &pw, &ph, px, 320u * 200u * 4u, &need) == SLIME_IO_OK);
    assert(pw == 320u && ph == 200u);
    assert(px[0] == 16 && px[1] == 20 && px[2] == 28); /* clipped outside */
    size_t mid = ((size_t)25 * 320u + 25u) * 4u;
    assert(px[mid] == 0 && px[mid + 1] == 182 && px[mid + 2] == 255); /* inside */
    free(px);

    /* Replay recorded stream with NO screen */
    const uint8_t *rec = NULL; size_t rec_len = 0;
    assert(slime_desktop_record_bytes(ctx, &rec, &rec_len) == SLIME_IO_OK && rec_len > 12);
    slime_desktop_v1_t *rep = NULL;
    assert(slime_desktop_create_replay(rec, rec_len, &rep) == SLIME_IO_OK);
    uint64_t rw = 0;
    assert(slime_desktop_open(rep, "Replay", 320, 200, 0, &rw) == SLIME_IO_OK);
    slime_desktop_event_t r1, r2, r3, r4;
    assert(slime_desktop_next_event(rep, rw, 0, &r1) == SLIME_IO_OK && r1.kind == SLIME_DESKTOP_EV_TEXT_INPUT);
    assert(slime_desktop_next_event(rep, rw, 0, &r2) == SLIME_IO_OK && r2.kind == SLIME_DESKTOP_EV_MOUSE_DOWN);
    assert(slime_desktop_next_event(rep, rw, 0, &r3) == SLIME_IO_OK && r3.kind == SLIME_DESKTOP_EV_RESIZE);
    assert(slime_desktop_next_event(rep, rw, 0, &r4) == SLIME_IO_OK && r4.kind == SLIME_DESKTOP_EV_CLOSE);
    assert(strcmp(r1.text, sample) == 0 && r3.width == 480 && r3.height == 300);
    slime_desktop_destroy(rep);

    /* Image dimension caps / overflow guard */
    const uint8_t tiny_px[4] = {1, 2, 3, 255};
    uint64_t bad_img = 0;
    assert(slime_desktop_image_create(ctx, w, tiny_px, 16385u, 1u, &bad_img) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_desktop_image_create(ctx, w, tiny_px, 0xFFFFFFFFu, 2u, &bad_img) == SLIME_IO_ERR_INVALID_INPUT);

    /* Replay rejects out-of-bounds ev.text_len even with valid checksum */
    uint8_t bad_rec[12u + sizeof(slime_desktop_event_t)];
    memset(bad_rec, 0, sizeof(bad_rec));
    uint32_t magic = SLIME_DESKTOP_RECORD_MAGIC, ver = SLIME_DESKTOP_RECORD_VERSION;
    slime_desktop_event_t bad_ev;
    memset(&bad_ev, 0, sizeof(bad_ev));
    bad_ev.kind = SLIME_DESKTOP_EV_TEXT_INPUT;
    bad_ev.text_len = SLIME_DESKTOP_TEXT_MAX;
    memcpy(bad_rec, &magic, 4);
    memcpy(bad_rec + 4, &ver, 4);
    memcpy(bad_rec + 8, &bad_ev, sizeof(bad_ev));
    uint32_t h = 2166136261u;
    for (size_t i = 0; i < sizeof(bad_ev); i++) { h ^= bad_rec[8 + i]; h *= 16777619u; }
    memcpy(bad_rec + 8 + sizeof(bad_ev), &h, 4);
    slime_desktop_v1_t *bad_rep = NULL;
    assert(slime_desktop_create_replay(bad_rec, sizeof(bad_rec), &bad_rep) == SLIME_IO_ERR_INVALID_INPUT);

    /* Legacy SLMD v1 header is rejected even when body aligns to sizeof(slime_desktop_event_t). */
    uint8_t v1_rec[12u + sizeof(slime_desktop_event_t)];
    memset(v1_rec, 0, sizeof(v1_rec));
    uint32_t v1_ver = 1u;
    memcpy(v1_rec, &magic, 4);
    memcpy(v1_rec + 4, &v1_ver, 4);
    uint32_t v1_h = 2166136261u;
    for (size_t i = 0; i < sizeof(slime_desktop_event_t); i++) { v1_h ^= v1_rec[8 + i]; v1_h *= 16777619u; }
    memcpy(v1_rec + 8 + sizeof(slime_desktop_event_t), &v1_h, 4);
    assert(slime_desktop_create_replay(v1_rec, sizeof(v1_rec), &bad_rep) == SLIME_IO_ERR_INVALID_INPUT);

    /* Close invalidates handle */
    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    assert(slime_desktop_clear(ctx, w, bg) == SLIME_IO_ERR_STALE_HANDLE);
    slime_desktop_destroy(ctx);
    printf("CORE_CONTRACT_OK\n");
}

static void write_ppm(const char *path, const uint8_t *rgba, uint32_t w, uint32_t h) {
    FILE *fp = fopen(path, "wb");
    assert(fp != NULL);
    fprintf(fp, "P6\n%u %u\n255\n", w, h);
    for (size_t i = 0; i < (size_t)w * (size_t)h; i++) {
        fwrite(rgba + i * 4, 1, 3, fp);
    }
    fclose(fp);
}

static void render_scene(slime_desktop_v1_t *ctx, uint64_t w, float scale) {
    assert(slime_desktop_set_scale(ctx, w, scale) == SLIME_IO_OK);
    slime_rgba_t bg = {245, 247, 250, 255};
    slime_rgba_t card = {255, 255, 255, 255};
    slime_rgba_t border = {210, 218, 228, 255};
    slime_rgba_t accent = {0, 113, 232, 255};
    slime_rgba_t ink = {20, 24, 30, 255};
    assert(slime_desktop_clear(ctx, w, bg) == SLIME_IO_OK);
    assert(slime_desktop_fill_rect(ctx, w, 16, 16, 448, 248, 10, card) == SLIME_IO_OK);
    assert(slime_desktop_stroke_rect(ctx, w, 16, 16, 448, 248, 1.5f, 10, border) == SLIME_IO_OK);
    assert(slime_desktop_fill_rect(ctx, w, 32, 32, 8, 28, 4, accent) == SLIME_IO_OK);
    assert(slime_desktop_draw_line(ctx, w, 32, 74, 448, 74, 1.5f, border) == SLIME_IO_OK);

    const char *lines[5] = {
        "English: Hello, Slime Desktop!",
        "French: Zo\xC3\xAB, r\xC3\xA9sum\xC3\xA9, \xC3\xA9t\xC3\xA9",
        "\xD9\x85\xD8\xB1\xD8\xAD\xD8\xA8\xD8\xA7 \xD8\xA8\xD8\xA7\xD9\x84\xD8\xB9\xD8\xA7\xD9\x84\xD9\x85", /* Arabic RTL */
        "\xE6\x97\xA5\xE6\x9C\xAC\xE8\xAA\x9E: \xE6\x9D\xB1\xE4\xBA\xAC\xE3\x80\x81\xE3\x81\x93\xE3\x82\x93\xE3\x81\xAB\xE3\x81\xA1\xE3\x81\xAF", /* Japanese */
        "Emoji: \xF0\x9F\x9A\x80 \xF0\x9F\x8E\xA8 \xE2\x9C\x85"
    };
    uint32_t flags[5] = {0, 0, SLIME_DESKTOP_TEXT_RTL, 0, 0};
    for (int i = 0; i < 5; i++) {
        float y = (i == 0) ? 36.0f : (88.0f + (float)(i - 1) * 40.0f);
        float x = (i == 0) ? 50.0f : 32.0f;
        assert(slime_desktop_draw_text(ctx, w, lines[i], strlen(lines[i]), x, y, 20.0f, ink, flags[i]) == SLIME_IO_OK);
    }
    float em_w = 0.0f, em_h = 0.0f;
    assert(slime_desktop_measure_text(ctx, w, lines[4], strlen(lines[4]), 20.0f, 0, &em_w, &em_h) == SLIME_IO_OK);
    assert(em_w > 60.0f && em_w < 260.0f && em_h > 10.0f && em_h < 40.0f);
    /* Tiny 2x2 RGBA image check */
    const uint8_t img_px[16] = {
        255, 64, 64, 255,  64, 200, 64, 255,
        64, 113, 232, 255, 255, 200, 32, 255
    };
    uint64_t img = 0;
    assert(slime_desktop_image_create(ctx, w, img_px, 2, 2, &img) == SLIME_IO_OK);
    assert(slime_desktop_draw_image(ctx, w, img, 412, 28, 36, 36) == SLIME_IO_OK);
    assert(slime_desktop_image_destroy(ctx, w, img) == SLIME_IO_OK);
}

static void test_golden(const char *dir) {
    float scales[3] = {1.0f, 1.5f, 2.0f};
    const char *labels[3] = {"100", "150", "200"};
    for (int i = 0; i < 3; i++) {
        slime_desktop_v1_t *ctx = NULL;
#if defined(SLIME_HAS_SDL3)
        assert(slime_desktop_create_sdl(SLIME_DESKTOP_FLAG_SOFTWARE, &ctx) == SLIME_IO_OK);
#else
        assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_SOFTWARE, &ctx) == SLIME_IO_OK);
#endif
        uint64_t w = 0;
        uint32_t lw = 480u, lh = 280u;
        assert(slime_desktop_open(ctx, "Golden", lw, lh,
            SLIME_DESKTOP_FLAG_SOFTWARE | SLIME_DESKTOP_FLAG_HIDDEN | SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);
        render_scene(ctx, w, scales[i]);
        uint32_t pw = 0, ph = 0; size_t need = 0;
        size_t cap = (size_t)(lw * 2u + 4u) * (size_t)(lh * 2u + 4u) * 4u;
        uint8_t *px = (uint8_t *)malloc(cap);
        assert(slime_desktop_capture_rgba(ctx, w, &pw, &ph, px, cap, &need) == SLIME_IO_OK);
        char path[512];
        snprintf(path, sizeof(path), "%s/stage_b_%s.ppm", dir, labels[i]);
        write_ppm(path, px, pw, ph);
        /* Verify non-blank pixels exist in text area */
        size_t non_bg = 0;
        for (size_t p = 0; p < (size_t)pw * (size_t)ph; p++) {
            if (px[p * 4] < 100 && px[p * 4 + 1] < 100 && px[p * 4 + 2] < 100) non_bg++;
        }
        printf("GOLDEN_%s %ux%u dark_px=%zu backend=%s\n", labels[i], pw, ph, non_bg, slime_desktop_backend_name(ctx));
        assert(pw == (uint32_t)(lw * scales[i]) && ph == (uint32_t)(lh * scales[i]));
        assert(non_bg > 500);
        free(px);
        assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
        slime_desktop_destroy(ctx);
    }
}

static void test_live_events(void) {
#if !defined(SLIME_HAS_SDL3)
    printf("SKIP_LIVE (no SDL3)\n");
#else
    slime_desktop_v1_t *ctx = NULL;
    assert(slime_desktop_create_sdl(SLIME_DESKTOP_FLAG_SOFTWARE, &ctx) == SLIME_IO_OK);
    uint64_t w = 0;
    assert(slime_desktop_open(ctx, "Live Test", 400, 300,
        SLIME_DESKTOP_FLAG_RESIZABLE | SLIME_DESKTOP_FLAG_SOFTWARE | SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);
    assert(slime_desktop_text_input_stop(ctx, w) == SLIME_IO_OK);
    assert(slime_desktop_text_input_start(ctx, w, 20, 80, 2, 20) == SLIME_IO_OK);

    const char *sample = "Zo\xC3\xAB, \xE6\x9D\xB1\xE4\xBA\xAC";
    SDL_Event e;
    SDL_zero(e);
    e.type = SDL_EVENT_TEXT_INPUT;
    e.text.text = sample;
    assert(SDL_PushEvent(&e));

    SDL_zero(e);
    e.type = SDL_EVENT_TEXT_EDITING;
    e.edit.text = "かな";
    e.edit.start = 1;
    assert(SDL_PushEvent(&e));

    char commit[3 * SLIME_DESKTOP_TEXT_MAX];
    for (size_t i = 0; i < SLIME_DESKTOP_TEXT_MAX - 1u; i++) {
        memcpy(commit + 3u * i, "東", 3u);
    }
    commit[sizeof(commit) - 3u] = '\0';
    SDL_zero(e);
    e.type = SDL_EVENT_TEXT_INPUT;
    e.text.text = commit;
    assert(SDL_PushEvent(&e));

    SDL_zero(e);
    e.type = SDL_EVENT_MOUSE_BUTTON_DOWN;
    e.button.button = 1; e.button.x = 55.0f; e.button.y = 77.0f;
    assert(SDL_PushEvent(&e));

    SDL_zero(e);
    e.type = SDL_EVENT_WINDOW_RESIZED;
    e.window.data1 = 640; e.window.data2 = 480;
    assert(SDL_PushEvent(&e));

    SDL_zero(e);
    e.type = SDL_EVENT_WINDOW_CLOSE_REQUESTED;
    assert(SDL_PushEvent(&e));

    char text[128] = {0};
    size_t committed = 0;
    int editing = 0;
    int clicked = 0, resized = 0, closed = 0;
    for (int i = 0; i < 64 && !closed; i++) {
        slime_desktop_event_t ev;
        assert(slime_desktop_next_event(ctx, w, 100, &ev) == SLIME_IO_OK);
        if (ev.kind == SLIME_DESKTOP_EV_TEXT_EDITING) {
            assert(strcmp(ev.text, "かな") == 0 && ev.sel_start == 1);
            editing++;
        }
        if (ev.kind == SLIME_DESKTOP_EV_TEXT_INPUT && !editing) {
            memcpy(text, ev.text, ev.text_len);
        } else if (ev.kind == SLIME_DESKTOP_EV_TEXT_INPUT) {
            assert(ev.text_len > 0 && ev.text_len % 3u == 0);
            assert(committed + ev.text_len <= strlen(commit));
            assert(memcmp(ev.text, commit + committed, ev.text_len) == 0);
            committed += ev.text_len;
        }
        if (ev.kind == SLIME_DESKTOP_EV_MOUSE_DOWN) clicked++;
        if (ev.kind == SLIME_DESKTOP_EV_RESIZE) resized++;
        if (ev.kind == SLIME_DESKTOP_EV_CLOSE) closed++;
    }
    printf("LIVE_OK backend=%s text=\"%s\" clicked=%d resized=%d closed=%d\n",
        slime_desktop_backend_name(ctx), text, clicked, resized, closed);
    assert(strcmp(text, sample) == 0 && clicked == 1 && resized >= 1 && closed == 1);
    assert(editing == 1 && committed == strlen(commit));
    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);
#endif
}

static void test_idle_and_pace(int do_pace) {
    slime_desktop_v1_t *ctx = NULL;
#if defined(SLIME_HAS_SDL3)
    assert(slime_desktop_create_sdl(SLIME_DESKTOP_FLAG_SOFTWARE, &ctx) == SLIME_IO_OK);
#else
    assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_SOFTWARE, &ctx) == SLIME_IO_OK);
#endif
    uint64_t w = 0;
    assert(slime_desktop_open(ctx, "Pace", 320, 200, SLIME_DESKTOP_FLAG_SOFTWARE, &w) == SLIME_IO_OK);
    if (!do_pace) {
        double c0 = cpu_secs(), t0 = mono_secs();
        slime_desktop_event_t ev;
        double end = t0 + 2.0;
        while (mono_secs() < end) {
            int rem = (int)((end - mono_secs()) * 1000.0);
            if (rem < 1) rem = 1;
            assert(slime_desktop_next_event(ctx, w, rem, &ev) == SLIME_IO_OK);
        }
        double dc = cpu_secs() - c0, dt = mono_secs() - t0;
        double pct = (dc / dt) * 100.0;
        printf("IDLE_CPU backend=%s wall=%.3fs cpu=%.4fs pct=%.3f%%\n",
            slime_desktop_backend_name(ctx), dt, dc, pct);
        assert(pct < 0.5);
    } else {
        double t0 = mono_secs();
        uint64_t dt_ns = 0;
        for (int i = 0; i < 600; i++) {
            assert(slime_desktop_begin_frame(ctx, w, &dt_ns) == SLIME_IO_OK);
            assert(slime_desktop_end_frame(ctx, w) == SLIME_IO_OK);
        }
        double elapsed = mono_secs() - t0;
        printf("PACE_600 backend=%s elapsed=%.3fs hz=%.1f\n",
            slime_desktop_backend_name(ctx), elapsed, (double)slime_desktop_get_refresh_hz(ctx, w));
        assert(elapsed >= 9.0 && elapsed <= 11.5);
    }
    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);
}

static void test_list_10k(void) {
    slime_desktop_v1_t *ctx = NULL;
#if defined(SLIME_HAS_SDL3)
    assert(slime_desktop_create_sdl(SLIME_DESKTOP_FLAG_SOFTWARE, &ctx) == SLIME_IO_OK);
#else
    assert(slime_desktop_create_headless(SLIME_DESKTOP_FLAG_SOFTWARE, &ctx) == SLIME_IO_OK);
#endif
    uint64_t w = 0;
    assert(slime_desktop_open(ctx, "10k List", 640, 480,
        SLIME_DESKTOP_FLAG_SOFTWARE | SLIME_DESKTOP_FLAG_HIDDEN | SLIME_DESKTOP_FLAG_NO_VSYNC, &w) == SLIME_IO_OK);
    const int total = 10000;
    const int row_h = 24;
    const int vis = 480 / row_h;
    slime_rgba_t bg = {20, 22, 26, 255}, row_a = {28, 32, 38, 255}, row_b = {34, 38, 46, 255}, ink = {230, 236, 244, 255};
    double t0 = mono_secs();
    for (int f = 0; f < 60; f++) {
        int start = (f * 160) % (total - vis);
        assert(slime_desktop_clear(ctx, w, bg) == SLIME_IO_OK);
        assert(slime_desktop_push_clip(ctx, w, 0, 0, 640, 480) == SLIME_IO_OK);
        for (int r = 0; r < vis; r++) {
            int idx = start + r;
            char label[64];
            snprintf(label, sizeof(label), "Row %05d: item payload", idx);
            float y = (float)(r * row_h);
            assert(slime_desktop_fill_rect(ctx, w, 0, y, 640, (float)row_h, 0, (idx & 1) ? row_a : row_b) == SLIME_IO_OK);
            assert(slime_desktop_draw_text(ctx, w, label, strlen(label), 12.0f, y + 4.0f, 14.0f, ink, 0) == SLIME_IO_OK);
        }
        assert(slime_desktop_pop_clip(ctx, w) == SLIME_IO_OK);
        assert(slime_desktop_end_frame(ctx, w) == SLIME_IO_OK);
    }
    double dt = mono_secs() - t0;
    double fps = 60.0 / dt;
    printf("LIST_10K backend=%s frames=60 elapsed=%.3fs fps=%.1f\n",
        slime_desktop_backend_name(ctx), dt, fps);
    assert(fps >= 60.0);
    assert(slime_desktop_close(ctx, w) == SLIME_IO_OK);
    slime_desktop_destroy(ctx);
}

int main(int argc, char **argv) {
    if (argc >= 2 && strcmp(argv[1], "--live") == 0) { test_live_events(); return 0; }
    if (argc >= 2 && strcmp(argv[1], "--idle") == 0) { test_idle_and_pace(0); return 0; }
    if (argc >= 2 && strcmp(argv[1], "--pace") == 0) { test_idle_and_pace(1); return 0; }
    if (argc >= 3 && strcmp(argv[1], "--golden") == 0) { test_golden(argv[2]); return 0; }
    if (argc >= 2 && strcmp(argv[1], "--list10k") == 0) { test_list_10k(); return 0; }
    test_core_contract();
    return 0;
}
