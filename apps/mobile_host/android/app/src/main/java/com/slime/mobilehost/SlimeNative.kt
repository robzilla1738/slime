package com.slime.mobilehost

import java.nio.ByteBuffer

/**
 * Typed JNI wrapper over `mobile_bridge.c` + pure-Slime `libmobile_core.a`.
 */
object SlimeNative {
    init {
        System.loadLibrary("slime_mobile_host")
    }

    const val CAP_FILES = 0
    const val CAP_KEYBOARD = 1
    const val CAP_CAMERA = 2
    const val CAP_LOCATION = 3
    const val CAP_NOTIFICATIONS = 4
    const val CAP_BACKGROUND_WORK = 5

    const val CAP_GRANTED = 2
    const val CAP_DENIED = 3

    const val LIFE_ACTIVE = 0
    const val LIFE_INACTIVE = 1
    const val LIFE_BACKGROUND = 2
    const val LIFE_LOW_MEMORY = 4

    external fun create(storageDir: String): Long
    external fun destroy(handle: Long)
    external fun docInsert(handle: Long, utf8: ByteArray): Int
    external fun docBackspace(handle: Long): Int
    external fun docSetCursor(handle: Long, pos: Int): Int
    external fun docUndo(handle: Long): Int
    external fun docRedo(handle: Long): Int
    external fun docRead(handle: Long): ByteArray
    external fun docDirty(handle: Long): Boolean
    external fun saveAtomic(handle: Long, faultStage: Int): Int
    external fun recoverWrite(handle: Long): Int
    external fun snapshotEncode(handle: Long): ByteArray
    external fun snapshotDecodeDirect(handle: Long, buffer: ByteBuffer, len: Int): Int
    external fun restoreSnapshot(handle: Long): Int
    external fun reopenOffline(handle: Long): Int
    external fun setLifecycle(handle: Long, phase: Int)
    external fun setTab(handle: Long, tab: Int)
    external fun setBatteryPressure(handle: Long, level: Int)
    external fun onRotation(handle: Long, width: Float, height: Float, orientation: Int)
    external fun onDeviceLoss(handle: Long)
    external fun resumeJobFallback(handle: Long): Int
    external fun focusSet(handle: Long, controlId: Int): Int
    external fun focusGet(handle: Long): Int
    external fun jobStart(handle: Long, total: Int, chunk: Int, qx: Int, qy: Int, qr: Int): Int
    external fun jobStep(handle: Long, packedPoints: IntArray): Int
    external fun jobCancel(handle: Long)
    external fun jobSummary(handle: Long): IntArray
    const val LAYOUT_FLOATS = 51

    external fun capRequest(handle: Long, capId: Int): Int
    external fun capSet(handle: Long, capId: Int, status: Int)
    external fun capGet(handle: Long, capId: Int): Int
    external fun computeLayout(
        width: Float,
        height: Float,
        safeTop: Float,
        safeBottom: Float,
        safeLeft: Float,
        safeRight: Float,
        keyboardInset: Float,
        fontScale: Float,
        orientation: Int,
    ): FloatArray
    external fun hitTest(layout: FloatArray, activeTab: Int, x: Float, y: Float): Int
    external fun a11yRole(handle: Long, layout: FloatArray, controlId: Int): IntArray
    external fun gameStep(handle: Long, touchXNorm: Float, dtMs: Int): Int
    external fun gameSummary(handle: Long): IntArray
    external fun exportCrashReplay(handle: Long, reason: String, outPath: String): Int
}
