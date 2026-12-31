#include <jni.h>
#include <stdint.h>
#include <stdlib.h>

#include "mobile_bridge.h"

/*
 * Checked JNI bridge for `com.slime.mobilehost.SlimeNative`.
 * Uses `GetDirectBufferAddress` for direct `ByteBuffer` snapshots and strict
 * bounds validation on all byte arrays, counts, and handles.
 */

static MobileHost *unwrap(jlong handle) {
    return (MobileHost *)(uintptr_t)handle;
}

JNIEXPORT jlong JNICALL
Java_com_slime_mobilehost_SlimeNative_create(JNIEnv *env, jclass cls, jstring dir_j) {
    (void)cls;
    if (!dir_j) return 0;
    const char *dir = (*env)->GetStringUTFChars(env, dir_j, NULL);
    if (!dir) return 0;
    MobileHost *host = mobile_host_create(dir, "android", NULL);
    (*env)->ReleaseStringUTFChars(env, dir_j, dir);
    return (jlong)(uintptr_t)host;
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_destroy(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    mobile_host_destroy(unwrap(handle));
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_docInsert(JNIEnv *env, jclass cls, jlong handle, jbyteArray utf8) {
    (void)cls;
    MobileHost *h = unwrap(handle);
    if (!h || !utf8) return 2;
    jsize len = (*env)->GetArrayLength(env, utf8);
    if (len < 0 || len > (jsize)MOBILE_DOC_CAP) return 1;
    uint8_t buf[MOBILE_DOC_CAP];
    if (len > 0) {
        (*env)->GetByteArrayRegion(env, utf8, 0, len, (jbyte *)buf);
    }
    return (jint)mobile_host_doc_insert(h, buf, (size_t)len);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_docBackspace(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    return (jint)mobile_host_doc_backspace(unwrap(handle));
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_docSetCursor(JNIEnv *env, jclass cls, jlong handle, jint pos) {
    (void)env; (void)cls;
    if (pos < 0) return 0;
    return (jint)mobile_host_doc_set_cursor(unwrap(handle), (uint32_t)pos);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_docUndo(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    return (jint)mobile_host_doc_undo(unwrap(handle));
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_docRedo(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    return (jint)mobile_host_doc_redo(unwrap(handle));
}

JNIEXPORT jbyteArray JNICALL
Java_com_slime_mobilehost_SlimeNative_docRead(JNIEnv *env, jclass cls, jlong handle) {
    (void)cls;
    MobileHost *h = unwrap(handle);
    if (!h) return NULL;
    uint8_t buf[MOBILE_DOC_CAP];
    size_t n = mobile_host_doc_read(h, buf, sizeof(buf));
    jbyteArray out = (*env)->NewByteArray(env, (jsize)n);
    if (out && n > 0) {
        (*env)->SetByteArrayRegion(env, out, 0, (jsize)n, (const jbyte *)buf);
    }
    return out;
}

JNIEXPORT jboolean JNICALL
Java_com_slime_mobilehost_SlimeNative_docDirty(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    return mobile_host_doc_dirty(unwrap(handle)) != 0u ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_saveAtomic(JNIEnv *env, jclass cls, jlong handle, jint fault_stage) {
    (void)env; (void)cls;
    uint64_t csum = 0;
    return (jint)mobile_host_save_atomic(unwrap(handle), (int)fault_stage, &csum);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_recoverWrite(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    return (jint)mobile_host_recover_write(unwrap(handle));
}

JNIEXPORT jbyteArray JNICALL
Java_com_slime_mobilehost_SlimeNative_snapshotEncode(JNIEnv *env, jclass cls, jlong handle) {
    (void)cls;
    MobileHost *h = unwrap(handle);
    if (!h) return NULL;
    uint8_t *snap = (uint8_t *)malloc(MOBILE_SNAP_MAX);
    if (!snap) return NULL;
    size_t n = mobile_host_snapshot_encode(h, snap, MOBILE_SNAP_MAX);
    jbyteArray out = (*env)->NewByteArray(env, (jsize)n);
    if (out && n > 0) {
        (*env)->SetByteArrayRegion(env, out, 0, (jsize)n, (const jbyte *)snap);
    }
    free(snap);
    return out;
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_snapshotDecodeDirect(JNIEnv *env, jclass cls, jlong handle, jobject buf, jint len) {
    (void)cls;
    MobileHost *h = unwrap(handle);
    if (!h || !buf || len <= 0) return 6;
    jlong cap = (*env)->GetDirectBufferCapacity(env, buf);
    if (cap < (jlong)len) return 6;
    const uint8_t *ptr = (const uint8_t *)(*env)->GetDirectBufferAddress(env, buf);
    if (!ptr) return 6;
    return (jint)mobile_host_snapshot_decode(h, ptr, (size_t)len);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_restoreSnapshot(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    return (jint)mobile_host_restore_snapshot(unwrap(handle));
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_reopenOffline(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    return (jint)mobile_host_reopen_offline(unwrap(handle));
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_setLifecycle(JNIEnv *env, jclass cls, jlong handle, jint phase) {
    (void)env; (void)cls;
    mobile_host_set_lifecycle(unwrap(handle), (uint32_t)phase);
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_setTab(JNIEnv *env, jclass cls, jlong handle, jint tab) {
    (void)env; (void)cls;
    if (tab >= 0) mobile_host_set_tab(unwrap(handle), (uint32_t)tab);
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_setBatteryPressure(JNIEnv *env, jclass cls, jlong handle, jint level) {
    (void)env; (void)cls;
    mobile_host_set_battery_pressure(unwrap(handle), (uint32_t)level);
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_onRotation(JNIEnv *env, jclass cls, jlong handle, jfloat w, jfloat h_px, jint orient) {
    (void)env; (void)cls;
    mobile_host_on_rotation(unwrap(handle), w, h_px, (uint32_t)orient);
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_onDeviceLoss(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    mobile_host_on_device_loss(unwrap(handle));
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_resumeJobFallback(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    return (jint)mobile_host_resume_job_fallback(unwrap(handle));
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_focusSet(JNIEnv *env, jclass cls, jlong handle, jint ctrl_id) {
    (void)env; (void)cls;
    return (jint)mobile_host_focus_set(unwrap(handle), (uint32_t)ctrl_id);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_focusGet(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    return (jint)mobile_host_focus_get(unwrap(handle));
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_jobStart(JNIEnv *env, jclass cls, jlong handle, jint total, jint chunk, jint qx, jint qy, jint qr) {
    (void)env; (void)cls;
    if (total < 0 || chunk <= 0 || qx < 0 || qy < 0 || qr < 0) return 2;
    return (jint)mobile_host_job_start(unwrap(handle), (uint32_t)total, (uint32_t)chunk, (uint32_t)qx, (uint32_t)qy, (uint32_t)qr);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_jobStep(JNIEnv *env, jclass cls, jlong handle, jintArray packed_pts) {
    (void)cls;
    MobileHost *h = unwrap(handle);
    if (!h || !packed_pts) return 0;
    jsize n = (*env)->GetArrayLength(env, packed_pts);
    if (n <= 0 || (n % 5) != 0) return 0;
    size_t count = (size_t)(n / 5);
    jint *raw = (*env)->GetIntArrayElements(env, packed_pts, NULL);
    if (!raw) return 0;
    MobileHostPoint *pts = (MobileHostPoint *)malloc(count * sizeof(MobileHostPoint));
    if (!pts) {
        (*env)->ReleaseIntArrayElements(env, packed_pts, raw, JNI_ABORT);
        return 0;
    }
    for (size_t i = 0; i < count; i++) {
        pts[i].id = (uint32_t)raw[i * 5];
        pts[i].x = (uint32_t)raw[i * 5 + 1];
        pts[i].y = (uint32_t)raw[i * 5 + 2];
        pts[i].capacity = (uint32_t)raw[i * 5 + 3];
        pts[i].closed = (uint32_t)raw[i * 5 + 4];
    }
    (*env)->ReleaseIntArrayElements(env, packed_pts, raw, JNI_ABORT);
    uint32_t stepped = mobile_host_job_step(h, pts, count);
    free(pts);
    return (jint)stepped;
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_jobCancel(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    mobile_host_job_cancel(unwrap(handle));
}

JNIEXPORT jintArray JNICALL
Java_com_slime_mobilehost_SlimeNative_jobSummary(JNIEnv *env, jclass cls, jlong handle) {
    (void)cls;
    MobileHostJobSummary s = mobile_host_job_summary(unwrap(handle));
    jint vals[6] = { (jint)s.phase, (jint)s.backend_mode, (jint)s.processed, (jint)s.total_points, (jint)s.best_id, (jint)s.eligible_count };
    jintArray out = (*env)->NewIntArray(env, 6);
    if (out) (*env)->SetIntArrayRegion(env, out, 0, 6, vals);
    return out;
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_capSet(JNIEnv *env, jclass cls, jlong handle, jint cap_id, jint status) {
    (void)env; (void)cls;
    (void)mobile_host_cap_set(unwrap(handle), (uint32_t)cap_id, (uint32_t)status);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_capGet(JNIEnv *env, jclass cls, jlong handle, jint cap_id) {
    (void)env; (void)cls;
    return (jint)mobile_host_cap_get(unwrap(handle), (uint32_t)cap_id);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_gameStep(JNIEnv *env, jclass cls, jlong handle, jfloat tx, jint dt_ms) {
    (void)env; (void)cls;
    return (jint)mobile_host_game_step(unwrap(handle), tx, (uint32_t)dt_ms);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_exportCrashReplay(JNIEnv *env, jclass cls, jlong handle, jstring reason_j, jstring path_j) {
    (void)cls;
    MobileHost *h = unwrap(handle);
    if (!h || !reason_j || !path_j) return -22;
    const char *reason = (*env)->GetStringUTFChars(env, reason_j, NULL);
    const char *path = (*env)->GetStringUTFChars(env, path_j, NULL);
    if (!reason || !path) {
        if (reason) (*env)->ReleaseStringUTFChars(env, reason_j, reason);
        if (path) (*env)->ReleaseStringUTFChars(env, path_j, path);
        return -12;
    }
    int rc = mobile_host_export_crash_replay_signal_safe(h, reason, path);
    (*env)->ReleaseStringUTFChars(env, reason_j, reason);
    (*env)->ReleaseStringUTFChars(env, path_j, path);
    return (jint)rc;
}
