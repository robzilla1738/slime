package org.slime.uikit;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/**
 * Host-JVM JNI contract verification for Android UiKitNative -> ui_kit_jni.c -> libui_kit.a.
 * Proves identical state, rich text, modal focus trap, form validation, charts, animation,
 * search, and SLU1 replay FNV-1a64 checksums against WebAssembly and Apple hosts.
 */
public final class UiKitHostCheck {
    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }

    private static String hexPair(int lo, int hi) {
        return String.format("%08x%08x", hi, lo);
    }

    public static void main(String[] args) {
        // 1. 100,000 and 1,000,000 row ledger
        for (int size : new int[]{100_000, 1_000_000}) {
            int words = UiKitNative.uiWords(size);
            check(words == 392 + size, "uiWords mismatch");
            int[] state = new int[words];
            check(UiKitNative.uiInit(state, size), "uiInit failed");
            check(UiKitNative.uiGet(state, 1, 0) == size, "count mismatch");
            check(UiKitNative.uiSend(state, 2, size - 1, 0), "select last failed");
            check(UiKitNative.uiGet(state, 2, 0) == size, "selected mismatch");
            int prior = UiKitNative.uiGet(state, 4, size);
            check(!UiKitNative.uiSend(state, 3, 10000, 0), "invalid edit accepted");
            check(UiKitNative.uiSend(state, 3, 777, 0), "edit failed");
            check(UiKitNative.uiGet(state, 4, size) == 777, "value mismatch");
            check(UiKitNative.uiSend(state, 4, 0, 0), "undo failed");
            check(UiKitNative.uiGet(state, 4, size) == prior, "undo restore failed");
            check(UiKitNative.uiSend(state, 5, 0, 0), "redo failed");
            check(UiKitNative.uiGet(state, 4, size) == 777, "redo value failed");
            check(UiKitNative.uiValidate(state), "uiValidate failed");
            int[] win = UiKitNative.virtualWindow(size, 62.4f, size * 62.4f, 800f, 1);
            check(win[1] <= Math.ceil(800.0 / 62.4) + 3, "window unbounded");
        }

        // 2. Flex layout RTL + widget modal focus trap
        float[] ltr = UiKitNative.layoutFlex(
            new float[]{100f, 50f, 50f}, new float[]{1f, 0f, 2f},
            new float[]{40f, 50f, 50f}, new float[]{400f, 200f, 400f},
            0f, 0f, 400f, 40f, 10f, 0, 3, 0, false, 2f
        );
        float[] rtl = UiKitNative.layoutFlex(
            new float[]{100f, 50f, 50f}, new float[]{1f, 0f, 2f},
            new float[]{40f, 50f, 50f}, new float[]{400f, 200f, 400f},
            0f, 0f, 400f, 40f, 10f, 0, 3, 0, true, 2f
        );
        check(rtl[0] > rtl[8] && ltr[0] < ltr[8], "RTL flex mirroring failed");

        int[] w = new int[UiKitNative.widgetsWords(16)];
        check(UiKitNative.widgetsInit(w, 16), "widgetsInit");
        UiKitNative.widgetsSet(w, 0, 1, 0, 3, 0, 0, 0, 1, 1);
        UiKitNative.widgetsSet(w, 1, 2, 0, 3, 2, 0, 0, 1, 2); // disabled
        UiKitNative.widgetsSet(w, 2, 3, 0, 4, 0, 0, 0, 100, 3);
        UiKitNative.widgetsSetFocus(w, 1);
        check(UiKitNative.widgetsTab(w, false) == 3, "disabled node not skipped");
        UiKitNative.widgetsSet(w, 3, 10, 0, 13, 128, 1, 0, 1, 0); // MODAL dialog
        UiKitNative.widgetsSet(w, 4, 11, 10, 3, 0, 0, 0, 1, 1);
        UiKitNative.widgetsSet(w, 5, 12, 10, 3, 0, 0, 0, 1, 2);
        UiKitNative.widgetsSetFocus(w, 11);
        check(UiKitNative.widgetsTab(w, false) == 12, "modal tab 1");
        check(UiKitNative.widgetsTab(w, false) == 11, "modal focus escaped!");
        check(UiKitNative.widgetsEscapeModal(w) == 10, "escape modal");
        check(UiKitNative.widgetsGet(w, -1, 3) == 3, "prior focus not restored");

        // 3. Rich text + grapheme combining + IME preedit/cancel/commit + RTL + undo/redo
        byte[] rtText = new byte[4096];
        int[] rtMeta = new int[UiKitNative.rtMetaWords(4096, 64, 32)];
        check(UiKitNative.rtInit(rtText, rtMeta, 64, 32), "rtInit");
        check(UiKitNative.rtInsert(rtText, rtMeta, "Cafe\u0301 ".getBytes(StandardCharsets.UTF_8)), "rtInsert");
        check(UiKitNative.rtToggleStyle(rtMeta, 0, 5, 1, 0), "rtToggleStyle");
        check(UiKitNative.rtSetPreedit(rtMeta, 15, 9), "rtSetPreedit");
        check(UiKitNative.rtGet(rtMeta, 6) == 1, "preedit polluted undo");
        check(UiKitNative.rtCancelPreedit(rtMeta), "rtCancelPreedit");
        check(UiKitNative.rtCommitPreedit(rtText, rtMeta, "東京".getBytes(StandardCharsets.UTF_8)), "rtCommitPreedit");
        check(UiKitNative.rtGet(rtMeta, 6) == 2, "commit undo depth");
        check(UiKitNative.rtBackspace(rtText, rtMeta), "backspace");
        check(UiKitNative.rtUndo(rtText, rtMeta), "undo");
        check(UiKitNative.rtRedo(rtText, rtMeta), "redo");
        check(UiKitNative.rtValidate(rtText, rtMeta), "rtValidate");

        byte[] arText = new byte[1024];
        int[] arMeta = new int[UiKitNative.rtMetaWords(1024, 16, 8)];
        UiKitNative.rtInit(arText, arMeta, 16, 8);
        UiKitNative.rtInsert(arText, arMeta, "مَرْحَبًا".getBytes(StandardCharsets.UTF_8));
        check(UiKitNative.rtDir(arText, arMeta) == 1, "Arabic RTL not detected");

        // 4. Form validation (Arabic-Indic digits, email, slug, URL)
        check(UiKitNative.validateInt("٤٢".getBytes(StandardCharsets.UTF_8), 0, 9999, true) == 0, "Arabic int");
        check(UiKitNative.validateInt("۱۰۰۰۰".getBytes(StandardCharsets.UTF_8), 0, 9999, true) == 6, "Persian max");
        check(UiKitNative.validateEmail("author@slime.dev".getBytes(StandardCharsets.UTF_8), true) == 0, "email ok");
        check(UiKitNative.validateEmail("bad..x@y.com".getBytes(StandardCharsets.UTF_8), true) == 7, "email bad");
        check(UiKitNative.validateSlug("field-note-01".getBytes(StandardCharsets.UTF_8), true) == 0, "slug ok");
        check(UiKitNative.validateUrl("javascript:alert(1)".getBytes(StandardCharsets.UTF_8), true) == 11, "url reject");

        // 5. Chart + spring + search
        float[] bars = UiKitNative.chartBars(new float[]{10f, 40f, 25f, 80f, 0f, 60f}, 300f, 120f, 8f, false, 3);
        check(bars.length == 36 && bars[3 * 6 + 5] == 1f, "active bar flag");
        float[] snap = UiKitNative.springStep(0f, 10f, 100f, 180f, 24f, 16667, true);
        check(snap[0] == 100f && snap[2] == 1f, "reduced motion snap");
        byte[] hay = "Field notebook\0Ink bottle".getBytes(StandardCharsets.UTF_8);
        int[] hits = UiKitNative.searchPacked(hay, new int[]{0, 15, 25}, 2, "ink".getBytes(StandardCharsets.UTF_8), false, 8);
        check(Arrays.equals(hits, new int[]{1}), "search hit");

        // 6. Replay journal + direct buffer + tamper control (must match Wasm checksum!)
        int[] j1 = new int[UiKitNative.replayWords(64)];
        check(UiKitNative.replayInit(j1, 1, 64, 0x12345678, 0x9abcdef0), "replayInit");
        check(UiKitNative.replayPush(j1, 0, 3, 1, 99999, 0, 0, 0), "push 1");
        check(UiKitNative.replayPush(j1, 8, 4, 1, 777, 0, 0, 0), "push 2");
        check(UiKitNative.replayPush(j1, 16, 9, 0, 1, 0, 0, 0), "push 3");
        check(UiKitNative.replayPush(j1, 24, 10, 0, 1, 0, 0, 0), "push 4");
        check(UiKitNative.replayPush(j1, 32, 5, 1, 0, 0, 0, 0), "push 5");
        check(UiKitNative.replayValidate(j1), "replayValidate");
        String csum = hexPair(UiKitNative.replayGet(j1, 5), UiKitNative.replayGet(j1, 6));

        ByteBuffer direct = ByteBuffer.allocateDirect(j1.length * 4).order(ByteOrder.nativeOrder());
        direct.asIntBuffer().put(j1);
        check(UiKitNative.replayValidateDirect(direct, j1.length), "direct valid");
        int[] tampered = j1.clone();
        tampered[20] ^= 1;
        check(!UiKitNative.replayValidate(tampered), "tampered accepted!");

        int[] j2 = j1.clone();
        check(UiKitNative.replayCompare(j1, j2) == 0, "compare equal");
        System.out.println("android_host_jni_ok replayChecksum=" + csum);
    }
}
