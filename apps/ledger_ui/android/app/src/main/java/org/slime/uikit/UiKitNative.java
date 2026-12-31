package org.slime.uikit;

import java.nio.ByteBuffer;

/**
 * Checked JNI bridge over the Slime-compiled libui_kit.a + ui_kit.h C ABI.
 * Written in Java so both Android Gradle/Kotlin and plain javac host-JNI
 * verification compile the exact same bridge source with zero duplication.
 */
public final class UiKitNative {
    static {
        System.loadLibrary("slime_ui_kit_jni");
    }

    private UiKitNative() {}

    // Retained 100k / 1M row ledger ABI (backward-compatible with ui_*)
    public static native int uiWords(int size);
    public static native boolean uiInit(int[] state, int size);
    public static native boolean uiValidate(int[] state);
    public static native int uiGet(int[] state, int field, int arg);
    public static native boolean uiSend(int[] state, int message, int a, int b);

    // FNV-1a64 deterministic checksums (lo, hi pair)
    public static native int[] fnvU32(int[] data);
    public static native int[] fnvU8(byte[] data);

    // Layout & virtual windowing
    public static native int[] virtualWindow(int total, float rowH, float scrollY, float viewH, int overscan);
    public static native float[] layoutFlex(
        float[] sizes, float[] grows, float[] mins, float[] maxs,
        float cx, float cy, float cw, float ch, float gap,
        int dir, int align, int justify, boolean rtl, float dpiScale
    );

    // Retained widget tree & modal focus trap
    public static native int widgetsWords(int cap);
    public static native boolean widgetsInit(int[] buf, int cap);
    public static native boolean widgetsSet(
        int[] buf, int index, int id, int parent, int role,
        int flags, int value, int minVal, int maxVal, int tabIndex
    );
    public static native boolean widgetsSetFocus(int[] buf, int id);
    public static native int widgetsTab(int[] buf, boolean reverse);
    public static native int widgetsEscapeModal(int[] buf);
    public static native int widgetsGet(int[] buf, int index, int field);
    public static native int themeRgba(int themeId, int tokenId);

    // Rich text + UTF-8/grapheme + IME preedit + spans + undo/redo
    public static native int rtMetaWords(int textCap, int maxSpans, int maxUndo);
    public static native boolean rtInit(byte[] textBuf, int[] metaBuf, int maxSpans, int maxUndo);
    public static native boolean rtInsert(byte[] textBuf, int[] metaBuf, byte[] utf8);
    public static native boolean rtBackspace(byte[] textBuf, int[] metaBuf);
    public static native boolean rtSetPreedit(int[] metaBuf, int byteLen, int cursorBytes);
    public static native boolean rtCancelPreedit(int[] metaBuf);
    public static native boolean rtCommitPreedit(byte[] textBuf, int[] metaBuf, byte[] utf8);
    public static native boolean rtToggleStyle(int[] metaBuf, int start, int end, int flag, int linkId);
    public static native boolean rtUndo(byte[] textBuf, int[] metaBuf);
    public static native boolean rtRedo(byte[] textBuf, int[] metaBuf);
    public static native int rtDir(byte[] textBuf, int[] metaBuf);
    public static native int rtGet(int[] metaBuf, int field);
    public static native boolean rtValidate(byte[] textBuf, int[] metaBuf);

    // Form validation (normalizes Arabic-Indic & Persian digits)
    public static native int validateInt(byte[] utf8, int minVal, int maxVal, boolean required);
    public static native int validateEmail(byte[] utf8, boolean required);
    public static native int validateSlug(byte[] utf8, boolean required);
    public static native int validateUrl(byte[] utf8, boolean required);

    // Deterministic chart geometry & spring animation
    public static native float[] chartBars(float[] values, float width, float height, float pad, boolean rtl, int activeIdx);
    public static native float[] springStep(float pos, float vel, float target, float stiffness, float damping, int dtUs, boolean reducedMotion);

    // Broad substring/fuzzy search
    public static native int[] searchPacked(byte[] haystack, int[] offsets, int count, byte[] needle, boolean fuzzy, int maxOut);

    // Replay journal (SLU1)
    public static native int replayWords(int maxEvents);
    public static native boolean replayInit(int[] buf, int appId, int maxEvents, int initLo, int initHi);
    public static native boolean replayPush(int[] buf, int tickMs, int kind, int targetId, int a, int b, int c, int auxFlags);
    public static native boolean replayValidate(int[] buf);
    public static native int replayGet(int[] buf, int field);
    public static native int replayCompare(int[] a, int[] b);
    public static native boolean replayValidateDirect(ByteBuffer buffer, int intLen);
}
