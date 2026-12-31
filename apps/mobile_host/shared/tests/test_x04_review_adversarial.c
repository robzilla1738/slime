#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif

#include <assert.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include "mobile_bridge.h"

/*
 * Blind adversarial C11 harness for X04 (links real libmobile_core.a + mobile_bridge.c).
 * Usage: test_x04_review_adversarial <temp_dir> <out_prefix>
 *
 * Tests:
 *  1. UTF-8 adversarial rejection (overlong, surrogate, >U+10FFFF, truncated, lone cont)
 *  2. Undo/redo 7+1 ring wraparound across 20 inserts + edit-after-undo
 *  3. Storage dir near MOBILE_PATH_MAX must NEVER overwrite committed note.txt via tmp truncation
 *  4. Empty document save/recover must NOT falsely commit unrelated/stale temp files
 *  5. Oversized note.txt on disk must NOT silently truncate with success=0
 *  6. SLMMOB01 snapshot round-trip must preserve compute job query, undo/redo, caps, and game state
 *  7. Write failure (unwritable dir / read-only) must leave journal clean (not stuck WRITE_STAGED)
 *  8. Ring wraparound (>64 events) + JSON escaping adversarial chars in SLMRUN02 export
 *  9. Extreme narrow viewport + font_scale=2.5 layout invariant (>= min_target_pt, no safe-area overflow)
 * 10. NULL-pointer guards on public C ABI entrypoints (must not segfault)
 */

static int failures = 0;
#define CHECK(cond, msg)                                                       \
    do {                                                                       \
        if (!(cond)) {                                                         \
            fprintf(stderr, "FAIL: %s (%s:%d)\n", (msg), __FILE__, __LINE__);  \
            failures++;                                                        \
        }                                                                      \
    } while (0)

static void read_doc_str(const MobileHost *h, char *out, size_t cap) {
    size_t n = mobile_host_doc_read(h, (uint8_t *)out, cap - 1);
    out[n] = '\0';
}

static void mkdir_p(const char *path) {
    char tmp[1024];
    snprintf(tmp, sizeof(tmp), "%s", path);
    size_t len = strlen(tmp);
    for (size_t i = 1; i < len; i++) {
        if (tmp[i] == '/') {
            tmp[i] = '\0';
            mkdir(tmp, 0700);
            tmp[i] = '/';
        }
    }
    mkdir(tmp, 0700);
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <temp_dir> <out_prefix>\n", argv[0]);
        return 2;
    }
    const char *base_dir = argv[1];
    const char *out_prefix = argv[2];
    mkdir_p(base_dir);

    /* 1. UTF-8 adversarial cases */
    {
        char d[256];
        snprintf(d, sizeof(d), "%s/utf8", base_dir);
        mkdir_p(d);
        MobileHost *h = mobile_host_create(d, "adv-utf8", NULL);
        CHECK(h != NULL, "create utf8 host");
        const uint8_t overlong2[] = { 0xc0, 0xaf };
        const uint8_t overlong3[] = { 0xe0, 0x80, 0xaf };
        const uint8_t surrogate[] = { 0xed, 0xa0, 0x80 };
        const uint8_t above_max[] = { 0xf4, 0x90, 0x80, 0x80 };
        const uint8_t trunc4[]    = { 0xf0, 0x9f, 0x98 };
        const uint8_t lone_cont[] = { 0x80 };
        const uint8_t valid4[]    = { 0xf0, 0x9f, 0x98, 0x80 }; /* U+1F600 */
        CHECK(mobile_host_doc_insert(h, overlong2, sizeof(overlong2)) == 3u, "reject overlong 2-byte UTF-8");
        CHECK(mobile_host_doc_insert(h, overlong3, sizeof(overlong3)) == 3u, "reject overlong 3-byte UTF-8");
        CHECK(mobile_host_doc_insert(h, surrogate, sizeof(surrogate)) == 3u, "reject UTF-16 surrogate UTF-8");
        CHECK(mobile_host_doc_insert(h, above_max, sizeof(above_max)) == 3u, "reject >U+10FFFF UTF-8");
        CHECK(mobile_host_doc_insert(h, trunc4, sizeof(trunc4)) == 3u, "reject truncated 4-byte UTF-8");
        CHECK(mobile_host_doc_insert(h, lone_cont, sizeof(lone_cont)) == 3u, "reject lone continuation byte");
        CHECK(mobile_host_doc_insert(h, valid4, sizeof(valid4)) == 0u, "accept valid 4-byte emoji UTF-8");
        CHECK(mobile_host_doc_backspace(h) == 0u, "backspace removes entire 4-byte scalar");
        char buf[64];
        read_doc_str(h, buf, sizeof(buf));
        CHECK(strlen(buf) == 0, "doc empty after backspacing 4-byte emoji");
        mobile_host_destroy(h);
    }

    /* 2. Undo/redo 7+1 ring wraparound */
    {
        char d[256];
        snprintf(d, sizeof(d), "%s/undo", base_dir);
        mkdir_p(d);
        MobileHost *h = mobile_host_create(d, "adv-undo", NULL);
        for (int i = 0; i < 20; i++) {
            uint8_t ch = (uint8_t)('a' + i);
            CHECK(mobile_host_doc_insert(h, &ch, 1) == 0u, "insert ring char");
        }
        int undone = 0;
        while (mobile_host_doc_undo(h) == 0u) undone++;
        CHECK(undone == 7, "7+1 ring supports exactly 7 undos");
        char buf[64];
        read_doc_str(h, buf, sizeof(buf));
        CHECK(strlen(buf) == 13, "doc length after 7 undos from 20 chars is 13");
        int redone = 0;
        while (mobile_host_doc_redo(h) == 0u) redone++;
        CHECK(redone == 7, "7 redos restore full 20 chars");
        read_doc_str(h, buf, sizeof(buf));
        CHECK(strlen(buf) == 20, "doc length restored to 20");
        /* Edit after undo must clear redo stack */
        CHECK(mobile_host_doc_undo(h) == 0u, "undo once");
        uint8_t z = 'Z';
        CHECK(mobile_host_doc_insert(h, &z, 1) == 0u, "insert after undo");
        CHECK(mobile_host_doc_redo(h) == 5u, "redo cleared after new insert");
        mobile_host_destroy(h);
    }

    /* 3. Storage dir near MOBILE_PATH_MAX (502 chars -> note.txt.tmp truncates to note.txt!) */
    {
        char long_dir[600];
        size_t n = (size_t)snprintf(long_dir, sizeof(long_dir), "%s", base_dir);
        while (n < 492) {
            int add = snprintf(long_dir + n, sizeof(long_dir) - n, "/aaaaaaaaaa");
            if (add <= 0) break;
            n += (size_t)add;
        }
        /* Pad to exactly 502 bytes so "<dir>/note.txt" is 511 bytes and ".tmp" would exceed 512! */
        while (n < 502) {
            long_dir[n++] = 'b';
        }
        long_dir[502] = '\0';
        mkdir_p(long_dir);
        char pre_path[620];
        snprintf(pre_path, sizeof(pre_path), "%s/note.txt", long_dir);
        FILE *pf = fopen(pre_path, "wb");
        if (pf) {
            fwrite("COMMITTED", 1, 9, pf);
            fclose(pf);
        }
        MobileHost *h = mobile_host_create(long_dir, "adv-pathmax", NULL);
        CHECK(h != NULL, "502-char dir create succeeds (save must reject -ENAMETOOLONG)");
        if (h) {
            CHECK(mobile_host_doc_insert(h, (const uint8_t *)"OVERWRITE_ME", 12) == 0u, "insert new edit");
            uint64_t cs = 0;
            int rc1 = mobile_host_save_atomic(h, MOBILE_FAULT_MID_TEMP, &cs);
            CHECK(rc1 == -ENAMETOOLONG, "save_atomic rejects path truncation with -ENAMETOOLONG");
            FILE *cf = fopen(pre_path, "rb");
            if (cf) {
                char saved[64] = { 0 };
                size_t slen = fread(saved, 1, sizeof(saved) - 1, cf);
                fclose(cf);
                saved[slen] = '\0';
                CHECK(strcmp(saved, "COMMITTED") == 0,
                      "pre-existing committed note.txt remained untouched on -ENAMETOOLONG");
            }
            mobile_host_destroy(h);
        }
        char too_long[520];
        memset(too_long, 'z', 515);
        too_long[515] = '\0';
        CHECK(mobile_host_create(too_long, "adv-toolong", NULL) == NULL,
              "mobile_host_create rejects storage_dir >= MOBILE_PATH_MAX - 1");
    }

    /* 4. Oversized note.txt must NOT silently truncate with rc=0 */
    {
        char d[256], p[320];
        snprintf(d, sizeof(d), "%s/oversize", base_dir);
        mkdir_p(d);
        snprintf(p, sizeof(p), "%s/note.txt", d);
        FILE *f = fopen(p, "wb");
        assert(f != NULL);
        char big[1500];
        memset(big, 'X', sizeof(big));
        fwrite(big, 1, sizeof(big), f);
        fclose(f);
        MobileHost *h = mobile_host_create(d, "adv-oversize", NULL);
        uint8_t out[MOBILE_DOC_CAP];
        size_t olen = 0;
        int rc = mobile_host_load_saved_doc(h, out, sizeof(out), &olen);
        CHECK(rc != 0, "load_saved_doc must reject oversized note.txt instead of silently truncating");
        mobile_host_destroy(h);
    }

    /* 5. SLMMOB01 snapshot round-trip: job query, undo/redo, caps, and game state */
    {
        char d[256];
        snprintf(d, sizeof(d), "%s/snap", base_dir);
        mkdir_p(d);
        MobileHost *src = mobile_host_create(d, "adv-snap-src", NULL);
        CHECK(mobile_host_doc_insert(src, (const uint8_t *)"one", 3) == 0u, "insert one");
        CHECK(mobile_host_doc_insert(src, (const uint8_t *)"two", 3) == 0u, "insert two");
        CHECK(mobile_host_cap_set(src, MOBILE_CAP_CAMERA, MOBILE_CAP_GRANTED) == 0u, "grant camera");
        CHECK(mobile_host_cap_set(src, MOBILE_CAP_KEYBOARD, MOBILE_CAP_DENIED) == 0u, "deny keyboard");

        MobileHostPoint pts[10];
        for (uint32_t i = 0; i < 10; i++) {
            pts[i] = (MobileHostPoint){ .id = i + 1, .x = 200 + i, .y = 200, .capacity = 2, .closed = 0 };
        }
        CHECK(mobile_host_job_start(src, 10, 4, 200, 200, 20) == 0u, "start job q=(200,200,r=20)");
        CHECK(mobile_host_job_step(src, pts, 10) == 4u, "step 4 points");
        for (int i = 0; i < 20; i++) {
            mobile_host_game_step(src, 0.77f, 16u);
        }
        MobileHostGameSummary sg = mobile_host_game_summary(src);
        CHECK(mobile_host_save_snapshot(src) == 0, "save snapshot");

        MobileHost *dst = mobile_host_create(d, "adv-snap-dst", NULL);
        CHECK(mobile_host_reopen_offline(dst) == 0, "reopen offline");
        CHECK(mobile_host_cap_get(dst, MOBILE_CAP_CAMERA) == MOBILE_CAP_GRANTED,
              "snapshot must preserve granted camera capability");
        CHECK(mobile_host_cap_get(dst, MOBILE_CAP_KEYBOARD) == MOBILE_CAP_DENIED,
              "snapshot must preserve denied keyboard capability");
        CHECK(mobile_host_doc_undo(dst) == 0u, "snapshot must preserve undo history");
        MobileHostGameSummary dg = mobile_host_game_summary(dst);
        CHECK(dg.ball_x == sg.ball_x && dg.ball_y == sg.ball_y && dg.paddle_x == sg.paddle_x,
              "snapshot must preserve mini-game ball/paddle physics state");
        /* Resume compute job after reopen: remaining points at (200..209,200) must match uninterrupted query (200,200,r=20) */
        CHECK(mobile_host_job_step(dst, pts, 10) == 4u, "resume step 4..8");
        CHECK(mobile_host_job_step(dst, pts, 10) == 2u, "resume step 8..10");
        MobileHostJobSummary dj = mobile_host_job_summary(dst);
        CHECK(dj.eligible_count == 10u,
              "snapshot must preserve job query_x/query_y/query_radius (got corrupted eligible_count!)");
        mobile_host_destroy(dst);
        mobile_host_destroy(src);
    }

    /* 6. Unwritable dir save failure must roll back journal (not stick in WRITE_STAGED) */
    {
        char d[256];
        snprintf(d, sizeof(d), "%s/missing_parent/nonexistent", base_dir);
        MobileHost *h = mobile_host_create(d, "adv-eio", NULL);
        CHECK(mobile_host_doc_insert(h, (const uint8_t *)"hello", 5) == 0u, "insert");
        uint64_t cs = 0;
        CHECK(mobile_host_save_atomic(h, MOBILE_FAULT_NONE, &cs) == -ENOENT, "save to nonexistent dir returns -ENOENT");
        CHECK(mobile_host_doc_dirty(h) == 1u, "dirty stays 1 after failed save");
        mobile_host_destroy(h);
    }

    /* 7. SLMRUN02 ring wraparound (>64 events) + JSON escaping adversarial strings */
    {
        char d[256], run_path[320];
        snprintf(d, sizeof(d), "%s/replay", base_dir);
        mkdir_p(d);
        snprintf(run_path, sizeof(run_path), "%s_wrap.slimerun", out_prefix);
        MobileHost *h = mobile_host_create(d, "ios\"\\bad\n", NULL);
        for (int i = 0; i < 90; i++) {
            mobile_host_record_event(h, MOBILE_EV_CAP_CALL, "req\"\\1\t", "lbl\"\\\n\x01end", (uint64_t)i);
        }
        CHECK(mobile_host_trace_count(h) == MOBILE_RING_CAP, "ring bounded at MOBILE_RING_CAP");
        int rc = mobile_host_export_crash_replay(h, "crash\"\\reason\nline2", run_path);
        CHECK(rc == 0, "export wrapped SLMRUN02 with JSON-special chars");
        mobile_host_destroy(h);
    }

    /* 8. Extreme narrow + Dynamic Type 2.5x layout check */
    {
        MobileHostLayout lo = mobile_host_compute_layout(280.0f, 568.0f, 20.0f, 20.0f, 70.0f, 70.0f, 0.0f, 2.5f, 0u);
        CHECK(lo.cap_btn.x + lo.cap_btn.w <= 280.0f - 70.0f + 0.01f &&
              lo.header.x + lo.header.w <= 280.0f - 70.0f + 0.01f,
              "narrow safe-area buttons and header stay inside right safe margin");
        CHECK(lo.min_target_pt <= lo.save_btn.w + 0.01f,
              "min_target_pt honestly reflects actual shrunk button width on extreme narrow viewport");
    }

    /* 9. Empty doc write_recover with stale 0-byte note.txt.tmp must NOT promote tmp over note.txt */
    {
        char d[256], final_p[320], tmp_p[320];
        snprintf(d, sizeof(d), "%s/empty_tmp", base_dir);
        mkdir_p(d);
        snprintf(final_p, sizeof(final_p), "%s/note.txt", d);
        snprintf(tmp_p, sizeof(tmp_p), "%s/note.txt.tmp", d);
        FILE *f = fopen(final_p, "wb");
        assert(f != NULL);
        fwrite("KEEP", 1, 4, f);
        fclose(f);
        FILE *tf = fopen(tmp_p, "wb");
        assert(tf != NULL);
        fclose(tf); /* empty 0-byte orphan tmp file */
        MobileHost *h = mobile_host_create(d, "adv-empty", NULL);
        CHECK(mobile_host_save_atomic(h, MOBILE_FAULT_MID_TEMP, NULL) == -ECANCELED, "stage empty doc mid-temp");
        CHECK(mobile_host_recover_write(h) == 0u, "recover empty orphan tmp");
        CHECK(mobile_host_doc_dirty(h) == 1u || mobile_host_doc_revision(h) == 0u, "did not falsely commit empty orphan");
        uint8_t saved[32] = { 0 };
        size_t slen = 0;
        CHECK(mobile_host_load_saved_doc(h, saved, sizeof(saved), &slen) == 0 && slen == 4 && memcmp(saved, "KEEP", 4) == 0,
              "committed KEEP intact after 0-byte orphan tmp recovery");
        mobile_host_destroy(h);
    }

    /* 10. NULL guards, CAP_KEYBOARD on backspace, write_abort after -EIO, signal-safe export */
    {
        CHECK(mobile_host_doc_insert(NULL, NULL, 0) == 2u, "null insert");
        CHECK(mobile_host_doc_backspace(NULL) == 2u, "null backspace");
        CHECK(mobile_host_doc_read(NULL, NULL, 0) == 0u, "null read");
        CHECK(mobile_host_save_atomic(NULL, 0, NULL) == -EINVAL, "null save_atomic");
        CHECK(mobile_host_recover_write(NULL) == 2u, "null recover_write");
        CHECK(mobile_host_restore_snapshot(NULL) == -EINVAL, "null restore_snapshot");
        CHECK(mobile_host_export_crash_replay_signal_safe(NULL, "x", "y") == -EINVAL, "null sigsafe export");

        char d[256], sig_path[320], tmp_check[340];
        snprintf(d, sizeof(d), "%s/caps_sig", base_dir);
        mkdir_p(d);
        snprintf(sig_path, sizeof(sig_path), "%s_sigsafe.slimerun", out_prefix);
        snprintf(tmp_check, sizeof(tmp_check), "%s.tmp", sig_path);
        MobileHost *h = mobile_host_create(d, "adv-caps-sig", NULL);
        CHECK(mobile_host_doc_insert(h, (const uint8_t *)"ab", 2) == 0u, "insert ab");
        CHECK(mobile_host_cap_set(h, MOBILE_CAP_KEYBOARD, MOBILE_CAP_DENIED) == 0u, "deny keyboard");
        CHECK(mobile_host_doc_backspace(h) == 8u, "backspace rejected when CAP_KEYBOARD denied");
        CHECK(mobile_host_export_crash_replay_signal_safe(h, "fatal_sig_11", sig_path) == 0, "sigsafe export ok");
        CHECK(access(tmp_check, F_OK) != 0, "sigsafe export leaves no stray .tmp file");
        mobile_host_destroy(h);
    }

    /* 11. Unwritable save followed by normal save must not hit ERR_WRITE_CONFLICT */
    {
        char d[256];
        snprintf(d, sizeof(d), "%s/missing_parent/nonexistent", base_dir);
        MobileHost *h = mobile_host_create(d, "adv-eio-retry", NULL);
        CHECK(mobile_host_doc_insert(h, (const uint8_t *)"hello", 5) == 0u, "insert");
        uint64_t cs = 0;
        CHECK(mobile_host_save_atomic(h, MOBILE_FAULT_NONE, &cs) == -ENOENT, "save to missing dir returns -ENOENT");
        CHECK(mobile_host_doc_dirty(h) == 1u, "dirty stays 1 after failed save");
        /* Confirm journal rolled back cleanly by creating dir and retrying save */
        mkdir_p(d);
        CHECK(mobile_host_save_atomic(h, MOBILE_FAULT_NONE, &cs) == 0, "retry save succeeds after abort");
        CHECK(mobile_host_doc_dirty(h) == 0u, "dirty cleared on retry commit");
        mobile_host_destroy(h);
    }

    /* 12. Craft valid-checksum SLMMOB01 v2 with invalid UTF-8 inside undo_buf? Check encode/decode bounds */
    {
        char d[256];
        snprintf(d, sizeof(d), "%s/snap_bounds", base_dir);
        mkdir_p(d);
        MobileHost *h = mobile_host_create(d, "adv-sbounds", NULL);
        uint8_t snap[MOBILE_SNAP_MAX];
        size_t sn = mobile_host_snapshot_encode(h, snap, sizeof(snap));
        CHECK(sn == 8472u, "empty doc SLMMOB01 v2 exact byte size (272+0+8192+8)");
        snap[sn - 1] ^= 0x80u;
        CHECK(mobile_host_snapshot_decode(h, snap, sn) == 7u, "corrupted checksum rejected");
        mobile_host_destroy(h);
    }

    printf("X04_ADV_C_DONE failures=%d\n", failures);
    return failures == 0 ? 0 : 1;
}
