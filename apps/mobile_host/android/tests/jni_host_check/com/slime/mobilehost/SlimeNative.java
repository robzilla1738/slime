package com.slime.mobilehost;

import java.nio.ByteBuffer;

/**
 * JVM mirror of `SlimeNative.kt` used exclusively by `MobileJniHostCheck` to
 * exercise every `mobile_jni.c` binding against `mobile_bridge.c` and pure-Slime
 * `libmobile_core.a` without duplicating `SlimeNative` on the Gradle classpath.
 */
public final class SlimeNative {
    private SlimeNative() {}

    public static final int CAP_FILES = 0;
    public static final int CAP_KEYBOARD = 1;
    public static final int CAP_CAMERA = 2;
    public static final int CAP_LOCATION = 3;
    public static final int CAP_NOTIFICATIONS = 4;
    public static final int CAP_BACKGROUND_WORK = 5;

    public static final int CAP_GRANTED = 2;
    public static final int CAP_DENIED = 3;
    public static final int CAP_UNAVAILABLE = 5;
    public static final int LAYOUT_FLOATS = 51;

    static {
        System.loadLibrary("slime_mobile_host");
    }

    public static native long create(String storageDir);
    public static native void destroy(long handle);
    public static native int docInsert(long handle, byte[] utf8);
    public static native int docBackspace(long handle);
    public static native int docSetCursor(long handle, int pos);
    public static native int docUndo(long handle);
    public static native int docRedo(long handle);
    public static native byte[] docRead(long handle);
    public static native boolean docDirty(long handle);
    public static native int saveAtomic(long handle, int faultStage);
    public static native int recoverWrite(long handle);
    public static native byte[] snapshotEncode(long handle);
    public static native int snapshotDecodeDirect(long handle, ByteBuffer buffer, int len);
    public static native int restoreSnapshot(long handle);
    public static native int reopenOffline(long handle);
    public static native void setLifecycle(long handle, int phase);
    public static native void setTab(long handle, int tab);
    public static native void setBatteryPressure(long handle, int level);
    public static native void onRotation(long handle, float width, float height, int orientation);
    public static native void onDeviceLoss(long handle);
    public static native int resumeJobFallback(long handle);
    public static native int focusSet(long handle, int controlId);
    public static native int focusGet(long handle);
    public static native int jobStart(long handle, int total, int chunk, int qx, int qy, int qr);
    public static native int jobStep(long handle, int[] packedPoints);
    public static native void jobCancel(long handle);
    public static native int[] jobSummary(long handle);
    public static native int capRequest(long handle, int capId);
    public static native void capSet(long handle, int capId, int status);
    public static native int capGet(long handle, int capId);
    public static native float[] computeLayout(
        float width,
        float height,
        float safeTop,
        float safeBottom,
        float safeLeft,
        float safeRight,
        float keyboardInset,
        float fontScale,
        int orientation
    );
    public static native int hitTest(float[] layout, int activeTab, float x, float y);
    public static native int[] a11yRole(long handle, float[] layout, int controlId);
    public static native int gameStep(long handle, float touchXNorm, int dtMs);
    public static native int[] gameSummary(long handle);
    public static native int exportCrashReplay(long handle, String reason, String outPath);
}
