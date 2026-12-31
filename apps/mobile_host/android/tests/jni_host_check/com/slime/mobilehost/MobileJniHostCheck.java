package com.slime.mobilehost;

import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;

/**
 * Live JVM -> JNI -> C11 bridge -> pure-Slime `libmobile_core.a` contract test,
 * covering all 5 newly wired bindings (`computeLayout`, `hitTest`, `a11yRole`,
 * `capRequest`, `gameSummary`) plus negative controls and round-trip state.
 */
public final class MobileJniHostCheck {
    private static void check(boolean cond, String msg) {
        if (!cond) {
            throw new AssertionError(msg);
        }
    }

    public static void main(String[] args) throws Exception {
        Path tmp = Files.createTempDirectory("slime_jni_x04_");
        long h = SlimeNative.create(tmp.toString());
        check(h != 0L, "create returned null handle");
        try {
            // 1. computeLayout (portrait, iPhone-sized viewport with keyboard inset)
            float[] layout = SlimeNative.computeLayout(390f, 844f, 47f, 34f, 0f, 0f, 260f, 1.0f, 0);
            check(layout != null && layout.length == SlimeNative.LAYOUT_FLOATS, "layout length != 51");
            float minTarget = layout[49];
            check(minTarget >= 44f, "min target pt too small: " + minTarget);
            float contentBottom = layout[48];
            check(contentBottom <= 844f - 260f + 0.01f, "contentBottom ignores keyboard inset: " + contentBottom);
            check(layout[50] == 0f, "expected portrait orientation 0");

            // 2. hitTest against real tab_notes and save_btn centers + invalid controls
            float notesCx = layout[4] + layout[6] * 0.5f;
            float notesCy = layout[5] + layout[7] * 0.5f;
            int hitNotes = SlimeNative.hitTest(layout, 0, notesCx, notesCy);
            check(hitNotes == 1, "expected hit on tab_notes (1), got " + hitNotes);
            float saveCx = layout[20] + layout[22] * 0.5f;
            float saveCy = layout[21] + layout[23] * 0.5f;
            int hitSave = SlimeNative.hitTest(layout, 0, saveCx, saveCy);
            check(hitSave == 5, "expected hit on save_btn (5), got " + hitSave);
            check(SlimeNative.hitTest(layout, 0, -10f, -10f) == 0, "expected miss offscreen");
            check(SlimeNative.hitTest(new float[3], 0, notesCx, notesCy) == 0, "bad layout len must return 0");
            check(SlimeNative.hitTest(null, 0, notesCx, notesCy) == 0, "null layout must return 0");

            // 3. a11yRole reports focused state + exact bounding box
            check(SlimeNative.focusSet(h, 5) == 5, "focusSet(5) failed");
            int[] a11y = SlimeNative.a11yRole(h, layout, 5);
            check(a11y != null && a11y.length == 7, "a11yRole length != 7");
            check(a11y[0] > 0, "expected non-zero role for save_btn");
            check(a11y[1] == 1, "expected save_btn focused=1");
            float bx = Float.intBitsToFloat(a11y[3]);
            float by = Float.intBitsToFloat(a11y[4]);
            check(Math.abs(bx - layout[20]) < 0.001f && Math.abs(by - layout[21]) < 0.001f, "a11y box mismatch");
            check(SlimeNative.a11yRole(0L, layout, 5) == null, "null handle must return null");
            check(SlimeNative.a11yRole(h, new float[10], 5) == null, "short layout must return null");

            // 4. capRequest denies cleanly without callback and rejects invalid cap IDs
            int capStatus = SlimeNative.capRequest(h, SlimeNative.CAP_CAMERA);
            check(capStatus == SlimeNative.CAP_DENIED, "expected denied without host callback, got " + capStatus);
            check(SlimeNative.capGet(h, SlimeNative.CAP_CAMERA) == SlimeNative.CAP_DENIED, "capGet mismatch");
            check(SlimeNative.capRequest(h, -1) == SlimeNative.CAP_UNAVAILABLE, "negative capId must fail closed");
            check(SlimeNative.capRequest(h, 99) == SlimeNative.CAP_UNAVAILABLE, "out-of-range capId must fail closed");
            check(SlimeNative.capRequest(0L, SlimeNative.CAP_CAMERA) == SlimeNative.CAP_UNAVAILABLE, "null handle must fail closed");

            // 5. gameStep + gameSummary preserve exact floats & tick progression
            SlimeNative.setTab(h, 2);
            int[] g0 = SlimeNative.gameSummary(h);
            check(g0 != null && g0.length == 10, "gameSummary length != 10");
            int ticks0 = g0[7];
            SlimeNative.gameStep(h, 0.75f, 16);
            int[] g1 = SlimeNative.gameSummary(h);
            check(g1 != null && g1.length == 10, "gameSummary after step failed");
            check(g1[7] == ticks0 + 1, "expected ticks to advance from " + ticks0 + " to " + (ticks0 + 1) + ", got " + g1[7]);
            float paddleX = Float.intBitsToFloat(g1[0]);
            check(Float.isFinite(paddleX) && paddleX > 0.5f, "expected paddle moved toward 0.75, got " + paddleX);
            check(SlimeNative.gameSummary(0L) == null, "null handle gameSummary must return null");

            // 6. Document + direct-buffer snapshot round-trip sanity check
            byte[] text = "hello-jni".getBytes(StandardCharsets.UTF_8);
            check(SlimeNative.docInsert(h, text) == 0, "docInsert failed");
            byte[] snap = SlimeNative.snapshotEncode(h);
            check(snap != null && snap.length > 0, "snapshotEncode empty");
            ByteBuffer direct = ByteBuffer.allocateDirect(snap.length);
            direct.put(snap).flip();
            check(SlimeNative.snapshotDecodeDirect(h, direct, snap.length) == 0, "snapshotDecodeDirect failed");

            // 7. Crash replay export emits SLMRUN02
            Path replay = tmp.resolve("crash.slimerun");
            check(SlimeNative.exportCrashReplay(h, "jni-test", replay.toString()) == 0, "exportCrashReplay failed");
            byte[] rbytes = Files.readAllBytes(replay);
            String magic = new String(rbytes, 0, 8, StandardCharsets.US_ASCII);
            check("SLMRUN02".equals(magic), "expected SLMRUN02 magic, got " + magic);

            System.out.println("JNI_HOST_CHECK_OK layout=" + layout.length + " ticks=" + g1[7] + " replay_bytes=" + rbytes.length);
        } finally {
            SlimeNative.destroy(h);
        }
    }
}
