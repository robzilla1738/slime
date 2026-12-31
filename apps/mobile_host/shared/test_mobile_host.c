#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif

#include <assert.h>
#include <errno.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include "mobile_bridge.h"

/*
 * Comprehensive C11 verification harness linking the real compiled
 * `libmobile_core.a` + `mobile_bridge.c` shared by iOS and Android hosts.
 *
 * Usage: test_mobile_host <temp_dir> [crash_out_path]
 */

typedef struct FakePlatform {
    uint32_t next_cap_reply;
    int bg_scheduled;
    int notify_count;
    int camera_count;
    int location_count;
    int crash_cb_count;
    uint64_t crash_events;
} FakePlatform;

static uint32_t fake_request_cap(void *ctx, uint32_t cap_id) {
    (void)cap_id;
    return ((FakePlatform *)ctx)->next_cap_reply;
}
static int fake_schedule_bg(void *ctx, uint32_t delay_secs, uint32_t req_chg) {
    (void)delay_secs; (void)req_chg;
    ((FakePlatform *)ctx)->bg_scheduled++;
    return 0;
}
static int fake_notify(void *ctx, const char *title, const char *body) {
    (void)title; (void)body;
    ((FakePlatform *)ctx)->notify_count++;
    return 0;
}
static int fake_camera(void *ctx, char *out_ref, size_t cap) {
    ((FakePlatform *)ctx)->camera_count++;
    snprintf(out_ref, cap, "frame://mock-1");
    return 0;
}
static int fake_location(void *ctx, double *lat, double *lon) {
    ((FakePlatform *)ctx)->location_count++;
    *lat = 33.5207;
    *lon = -86.8025;
    return 0;
}
static void fake_crash(void *ctx, const char *path, uint64_t events) {
    (void)path;
    FakePlatform *fp = (FakePlatform *)ctx;
    fp->crash_cb_count++;
    fp->crash_events = events;
}

static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static MobileHostCallbacks make_cbs(FakePlatform *fp) {
    MobileHostCallbacks cbs = {
        .ctx = fp,
        .monotonic_ns = NULL,
        .request_capability = fake_request_cap,
        .schedule_bg_work = fake_schedule_bg,
        .post_notification = fake_notify,
        .set_keyboard_visible = NULL,
        .capture_camera = fake_camera,
        .read_location = fake_location,
        .on_crash_exported = fake_crash,
    };
    return cbs;
}

static void assert_doc_eq(const MobileHost *h, const char *expected) {
    uint8_t buf[MOBILE_DOC_CAP + 1];
    size_t n = mobile_host_doc_read(h, buf, MOBILE_DOC_CAP);
    buf[n] = '\0';
    assert(n == strlen(expected));
    assert(memcmp(buf, expected, n) == 0);
}

static int cmp_double(const void *a, const void *b) {
    double da = *(const double *)a;
    double db = *(const double *)b;
    return (da > db) - (da < db);
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s <temp_dir> [crash_out_path]\n", argv[0]);
        return 2;
    }
    const char *dir = argv[1];
    char crash_path[MOBILE_PATH_MAX];
    if (argc >= 3) {
        snprintf(crash_path, sizeof(crash_path), "%s", argv[2]);
    } else {
        snprintf(crash_path, sizeof(crash_path), "%s/crash_latest.slimerun", dir);
    }
    mkdir(dir, 0700);

    FakePlatform fp = { .next_cap_reply = MOBILE_CAP_DENIED };
    MobileHostCallbacks cbs = make_cbs(&fp);
    MobileHost *h = mobile_host_create(dir, "host-c11", &cbs);
    assert(h != NULL);

    /* 1. UTF-8 editing, invalid UTF-8 rejection, undo/redo, search, dirty tracking */
    const char *s1 = "Hello \xC3\xA9\nSlime";
    assert(mobile_host_doc_insert(h, (const uint8_t *)s1, strlen(s1)) == 0u);
    assert(mobile_host_doc_dirty(h) == 1u);
    assert(mobile_host_doc_line_count(h) == 2u);
    assert(mobile_host_doc_search_count(h, (const uint8_t *)"Slime", 5) == 1u);
    const uint8_t bad_utf8[2] = { 0xffu, 0x80u };
    assert(mobile_host_doc_insert(h, bad_utf8, sizeof(bad_utf8)) == 3u); /* ERR_INVALID_UTF8 */
    assert_doc_eq(h, s1);

    /* Commit baseline document */
    uint64_t disk_csum = 0;
    assert(mobile_host_save_atomic(h, MOBILE_FAULT_NONE, &disk_csum) == 0);
    assert(mobile_host_doc_dirty(h) == 0u);
    assert(disk_csum == mobile_host_doc_checksum(h));

    /* 2. Suspend during write across all 3 fault stages */
    const char *extra = " mobile";
    assert(mobile_host_doc_insert(h, (const uint8_t *)extra, strlen(extra)) == 0u);
    assert(mobile_host_doc_dirty(h) == 1u);

    /* Stage 1: mid-temp truncation -> old committed file intact, live edits stay dirty */
    assert(mobile_host_save_atomic(h, MOBILE_FAULT_MID_TEMP, &disk_csum) == -ECANCELED);
    assert(mobile_host_get_lifecycle(h) == 2u); /* LIFE_BACKGROUND */
    assert(mobile_host_recover_write(h) == 0u);
    assert(mobile_host_doc_dirty(h) == 1u);
    uint8_t saved_buf[MOBILE_DOC_CAP + 1];
    size_t saved_len = 0;
    assert(mobile_host_load_saved_doc(h, saved_buf, MOBILE_DOC_CAP, &saved_len) == 0);
    saved_buf[saved_len] = '\0';
    assert(strcmp((char *)saved_buf, s1) == 0);

    /* Stage 2: complete temp before rename -> recovery renames & commits atomically */
    mobile_host_set_lifecycle(h, 0u);
    assert(mobile_host_save_atomic(h, MOBILE_FAULT_PRE_RENAME, &disk_csum) == -ECANCELED);
    assert(mobile_host_recover_write(h) == 0u);
    assert(mobile_host_doc_dirty(h) == 0u);
    assert(mobile_host_load_saved_doc(h, saved_buf, MOBILE_DOC_CAP, &saved_len) == 0);
    saved_buf[saved_len] = '\0';
    assert(strcmp((char *)saved_buf, "Hello \xC3\xA9\nSlime mobile") == 0);

    /* Stage 3: post-rename crash before journal commit -> recovery finalizes commit */
    assert(mobile_host_doc_insert(h, (const uint8_t *)"!", 1) == 0u);
    assert(mobile_host_save_atomic(h, MOBILE_FAULT_POST_RENAME, &disk_csum) == -ECANCELED);
    assert(mobile_host_recover_write(h) == 0u);
    assert(mobile_host_doc_dirty(h) == 0u);
    assert_doc_eq(h, "Hello \xC3\xA9\nSlime mobile!");

    /* Undo back to previous edit and redo */
    assert(mobile_host_doc_undo(h) == 0u);
    assert_doc_eq(h, "Hello \xC3\xA9\nSlime mobile");
    assert(mobile_host_doc_redo(h) == 0u);
    assert_doc_eq(h, "Hello \xC3\xA9\nSlime mobile!");

    /* 3. Compute job: uninterrupted parity vs rotation + device loss + battery pressure */
    MobileHostPoint pts[1000];
    for (uint32_t i = 0; i < 1000; i++) {
        pts[i].id = i + 1u;
        pts[i].x = (i * 37u) % 32768u;
        pts[i].y = (i * 91u) % 32768u;
        pts[i].capacity = (i % 7u == 0u) ? 0u : 2u;
        pts[i].closed = (i % 13u == 0u) ? 1u : 0u;
    }
    pts[400] = (MobileHostPoint){ .id = 7777, .x = 100, .y = 100, .capacity = 1, .closed = 0 };
    pts[800] = (MobileHostPoint){ .id = 5555, .x = 100, .y = 100, .capacity = 1, .closed = 0 };

    MobileHost *ref = mobile_host_create(dir, "ref", &cbs);
    assert(mobile_host_job_start(ref, 1000, 1000, 100, 100, 50) == 0u);
    assert(mobile_host_job_step(ref, pts, 1000) == 1000u);
    MobileHostJobSummary rs = mobile_host_job_summary(ref);
    assert(rs.phase == 3u && rs.best_id == 5555u && rs.best_distance == 0u);

    mobile_host_set_tab(h, 1u);
    assert(mobile_host_focus_set(h, 9u) == 9u); /* CTRL_RUN_JOB_BTN */
    assert(mobile_host_job_start(h, 1000, 200, 100, 100, 50) == 0u);
    assert(mobile_host_job_step(h, pts, 1000) == 200u);
    mobile_host_on_rotation(h, 844.0f, 390.0f, 1u);
    assert(mobile_host_focus_get(h) == 9u);
    mobile_host_on_device_loss(h);
    mobile_host_set_battery_pressure(h, 1u); /* FAIR -> chunk 100 */
    assert(mobile_host_resume_job_fallback(h) == 0u);
    mobile_host_set_battery_pressure(h, 2u); /* SERIOUS -> chunk 50 */
    mobile_host_set_lifecycle(h, 4u);        /* LIFE_LOW_MEMORY pauses job */
    assert(mobile_host_job_summary(h).phase == 2u);
    mobile_host_set_battery_pressure(h, 1u);
    assert(mobile_host_resume_job_fallback(h) == 0u);
    while (mobile_host_job_summary(h).phase == 1u) {
        assert(mobile_host_job_step(h, pts, 1000) > 0u);
    }
    MobileHostJobSummary hs = mobile_host_job_summary(h);
    assert(hs.phase == 3u && hs.backend_mode == 1u);
    assert(hs.best_id == rs.best_id && hs.best_distance == rs.best_distance && hs.eligible_count == rs.eligible_count);
    assert(hs.device_loss_count == 1u && hs.rotation_count == 1u);
    assert(mobile_host_focus_get(h) == 9u);

    /* 4. Layout, >=44pt touch targets, accessibility focus, and keyboard inset */
    MobileHostLayout p_lo = mobile_host_compute_layout(390, 844, 47, 34, 0, 0, 280, 1.0f, 0);
    assert(p_lo.min_target_pt >= 44.0f && p_lo.save_btn.h >= 44.0f && p_lo.save_btn.w >= 44.0f);
    assert(mobile_host_hit_test(&p_lo, 0u, p_lo.save_btn.x + 2, p_lo.save_btn.y + 2) == 5u);
    MobileHostLayout l_lo = mobile_host_compute_layout(844, 390, 0, 21, 47, 47, 0, 2.0f, 1);
    assert(l_lo.orientation == 1u && l_lo.min_target_pt >= 44.0f);
    assert(l_lo.editor.x + l_lo.editor.w <= l_lo.compute_canvas.x + 0.01f);
    uint32_t foc = 0, ena = 0;
    MobileLayoutBox box = { 0 };
    uint32_t role = mobile_host_a11y_role(h, &l_lo, 9u, &foc, &ena, &box);
    assert(role == 3u && foc == 1u && ena == 1u && box.h >= 44.0f);

    /* 5. Capabilities: denied vs granted across camera, location, notifications, bg work */
    char ref_buf[64] = { 0 };
    double lat = 0, lon = 0;
    assert(mobile_host_camera_snap(h, ref_buf, sizeof(ref_buf)) == -EACCES);
    assert(mobile_host_location_read(h, &lat, &lon) == -EACCES);
    assert(mobile_host_notify(h, "Note", "Saved") == -EACCES);
    assert(mobile_host_schedule_bg(h, 60, 1) == -EACCES);
    assert(mobile_host_cap_request(h, MOBILE_CAP_CAMERA) == MOBILE_CAP_DENIED);
    fp.next_cap_reply = MOBILE_CAP_GRANTED;
    assert(mobile_host_cap_request(h, MOBILE_CAP_CAMERA) == MOBILE_CAP_GRANTED);
    assert(mobile_host_cap_request(h, MOBILE_CAP_LOCATION) == MOBILE_CAP_GRANTED);
    assert(mobile_host_cap_request(h, MOBILE_CAP_NOTIFICATIONS) == MOBILE_CAP_GRANTED);
    assert(mobile_host_cap_request(h, MOBILE_CAP_BACKGROUND_WORK) == MOBILE_CAP_GRANTED);
    assert(mobile_host_camera_snap(h, ref_buf, sizeof(ref_buf)) == 0 && strcmp(ref_buf, "frame://mock-1") == 0);
    assert(mobile_host_location_read(h, &lat, &lon) == 0 && lat > 33.0 && lon < -86.0);
    assert(mobile_host_notify(h, "Note", "Saved") == 0);
    assert(mobile_host_schedule_bg(h, 60, 1) == 0);

    /* 6. Mini-game deterministic replay parity */
    MobileHost *g1 = mobile_host_create(dir, "g1", &cbs);
    MobileHost *g2 = mobile_host_create(dir, "g2", &cbs);
    for (int t = 0; t < 240; t++) {
        float tx = 0.5f + 0.3f * sinf((float)t * 0.08f);
        assert(mobile_host_game_step(g1, tx, 16u) == 1u);
        assert(mobile_host_game_step(g2, tx, 16u) == 1u);
    }
    MobileHostGameSummary gs1 = mobile_host_game_summary(g1);
    MobileHostGameSummary gs2 = mobile_host_game_summary(g2);
    assert(gs1.ticks == 240u && gs1.score == gs2.score && gs1.lives == gs2.lives);
    assert(gs1.ball_x == gs2.ball_x && gs1.ball_y == gs2.ball_y);

    /* 7. Snapshot persist + offline reopen + tamper rejection */
    assert(mobile_host_save_snapshot(h) == 0);
    MobileHost *re = mobile_host_create(dir, "reopen", &cbs);
    assert(mobile_host_reopen_offline(re) == 0);
    assert(mobile_host_get_offline(re) == 1u);
    assert(mobile_host_focus_get(re) == 9u);
    assert(mobile_host_get_tab(re) == 1u);
    assert_doc_eq(re, "Hello \xC3\xA9\nSlime mobile!");
    uint8_t snap[MOBILE_SNAP_MAX];
    size_t sn = mobile_host_snapshot_encode(h, snap, sizeof(snap));
    assert(sn > 128);
    snap[sn / 2] ^= 0x01u;
    assert(mobile_host_snapshot_decode(re, snap, sn) == 7u); /* ERR_CHECKSUM */

    /* 8. Crash-to-replay SLMRUN02 export + R2 ring-wrap uncovered_head check */
    for (int i = 0; i < 80; i++) {
        mobile_host_record_event(h, MOBILE_EV_CAP_CALL, "wrap", "tick", (uint64_t)i);
    }
    assert(mobile_host_export_crash_replay(h, "simulated_sigabrt_low_mem", crash_path) == 0);
    assert(fp.crash_cb_count == 1 && fp.crash_events == MOBILE_RING_CAP);
    FILE *cf = fopen(crash_path, "rb");
    assert(cf != NULL);
    uint8_t magic[8] = { 0 };
    assert(fread(magic, 1, 8, cf) == 8 && memcmp(magic, "SLMRUN02", 8) == 0);
    char hdr_probe[1280] = { 0 };
    (void)fseek(cf, 20, SEEK_SET);
    size_t hr = fread(hdr_probe, 1, sizeof(hdr_probe) - 1, cf);
    hdr_probe[hr] = '\0';
    assert(strstr(hdr_probe, "\"uncovered_head\"") != NULL);
    fclose(cf);

    /* R2 regressions: long path -ENAMETOOLONG, empty-doc orphan tmp, v2 full snapshot,
     * restore_snapshot preserving online mode, null guards, and tight safe area. */
    char long_dir[MOBILE_PATH_MAX];
    memset(long_dir, 'a', sizeof(long_dir) - 1);
    long_dir[sizeof(long_dir) - 1] = '\0';
    assert(mobile_host_create(long_dir, "too-long", &cbs) == NULL);
    assert(mobile_host_save_atomic(NULL, 0, NULL) == -EINVAL);
    assert(mobile_host_doc_insert(NULL, NULL, 0) == 2u);

    /* Empty-doc orphan tmp file must NOT be falsely promoted on recovery. */
    char empty_dir[MOBILE_PATH_MAX];
    snprintf(empty_dir, sizeof(empty_dir), "%s/empty_case", dir);
    mkdir(empty_dir, 0700);
    MobileHost *eh = mobile_host_create(empty_dir, "empty", &cbs);
    assert(eh != NULL);
    assert(mobile_host_save_atomic(eh, MOBILE_FAULT_MID_TEMP, &disk_csum) == -ECANCELED);
    assert(mobile_host_recover_write(eh) == 0u);
    assert(mobile_host_doc_dirty(eh) == 1u);
    mobile_host_destroy(eh);

    /* Full SLMMOB01 v2 round-trip preserves job query, caps, undo ring, game state, and online flag. */
    char rt_dir[MOBILE_PATH_MAX];
    snprintf(rt_dir, sizeof(rt_dir), "%s/rt_v2", dir);
    mkdir(rt_dir, 0700);
    MobileHost *src = mobile_host_create(rt_dir, "v2", &cbs);
    assert(mobile_host_doc_insert(src, (const uint8_t *)"one", 3) == 0u);
    assert(mobile_host_doc_insert(src, (const uint8_t *)"two", 3) == 0u);
    assert(mobile_host_job_start(src, 1000, 100, 123, 456, 78) == 0u);
    assert(mobile_host_cap_set(src, MOBILE_CAP_CAMERA, MOBILE_CAP_GRANTED) == 0u);
    assert(mobile_host_cap_set(src, MOBILE_CAP_FILES, MOBILE_CAP_DENIED) == 0u);
    assert(mobile_host_game_step(src, 0.3f, 16u) == 1u);
    mobile_host_set_offline(src, 0);
    assert(mobile_host_save_snapshot(src) == 0);
    MobileHost *dst = mobile_host_create(rt_dir, "v2-dst", &cbs);
    assert(mobile_host_restore_snapshot(dst) == 0);
    assert(mobile_host_get_offline(dst) == 0u);
    assert(mobile_host_cap_get(dst, MOBILE_CAP_CAMERA) == MOBILE_CAP_GRANTED);
    assert(mobile_host_cap_get(dst, MOBILE_CAP_FILES) == MOBILE_CAP_DENIED);
    assert(mobile_host_doc_undo(dst) == 0u);
    assert_doc_eq(dst, "one");
    assert(mobile_host_game_summary(dst).ticks == 1u);
    /* Verify job query (123, 456, r=78) and chunk size survived SLMMOB01 v2 round-trip. */
    MobileHostPoint qpts[1000];
    memset(qpts, 0, sizeof(qpts));
    qpts[10] = (MobileHostPoint){ .id = 999, .x = 123, .y = 456, .capacity = 1, .closed = 0 };
    assert(mobile_host_job_step(dst, qpts, 1000) == 100u);
    MobileHostJobSummary djs = mobile_host_job_summary(dst);
    assert(djs.best_id == 999u && djs.best_distance == 0u && djs.eligible_count == 1u);
    mobile_host_destroy(dst);
    mobile_host_destroy(src);

    /* Oversize saved document must return -EFBIG rather than silently truncating. */
    char big_dir[MOBILE_PATH_MAX];
    snprintf(big_dir, sizeof(big_dir), "%s/big_case", dir);
    mkdir(big_dir, 0700);
    char big_note[MOBILE_PATH_MAX];
    snprintf(big_note, sizeof(big_note), "%s/note.txt", big_dir);
    FILE *bf = fopen(big_note, "wb");
    assert(bf != NULL);
    uint8_t pad[MOBILE_DOC_CAP + 1];
    memset(pad, 'x', sizeof(pad));
    assert(fwrite(pad, 1, sizeof(pad), bf) == sizeof(pad));
    fclose(bf);
    MobileHost *bh = mobile_host_create(big_dir, "big", &cbs);
    assert(mobile_host_load_saved_doc(bh, saved_buf, MOBILE_DOC_CAP, &saved_len) == -EFBIG);
    mobile_host_destroy(bh);

    /* Tight safe area never overflows right margin. */
    MobileHostLayout tight = mobile_host_compute_layout(280, 480, 0, 0, 70, 70, 0, 2.5f, 0);
    assert(tight.header.x + tight.header.w <= 210.01f);
    assert(tight.cap_btn.x + tight.cap_btn.w <= 210.01f);

    /* 9. Cold-start latency probe (100 create+init+first-layout+destroy cycles) */
    double samples_ms[100];
    for (int i = 0; i < 100; i++) {
        uint64_t t0 = now_ns();
        MobileHost *tmp = mobile_host_create(dir, "cold", &cbs);
        (void)mobile_host_compute_layout(390, 844, 47, 34, 0, 0, 0, 1.0f, 0);
        uint64_t t1 = now_ns();
        samples_ms[i] = (double)(t1 - t0) / 1e6;
        mobile_host_destroy(tmp);
    }
    qsort(samples_ms, 100, sizeof(double), cmp_double);
    printf("PASS mobile_host_test: utf8/undo/redo, 3-stage atomic write recovery, device-loss/rotation/battery job parity, layout/a11y/focus, 6 caps, game replay, offline snapshot+tamper, SLMRUN02 export (%llu events)\n",
           (unsigned long long)fp.crash_events);
    printf("CORE_INIT_MS n=100 p50=%.4f p95=%.4f max=%.4f (budget=300.0ms desktop-core-only; physical phone launch remains --open)\n",
           samples_ms[50], samples_ms[95], samples_ms[99]);

    mobile_host_destroy(re);
    mobile_host_destroy(g2);
    mobile_host_destroy(g1);
    mobile_host_destroy(ref);
    mobile_host_destroy(h);
    return 0;
}
