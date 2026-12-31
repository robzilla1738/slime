#include <jni.h>
#include <stdint.h>
#include <stdlib.h>

#include "mobile_bridge.h"

/*
 * Checked JNI bridge for `com.slime.mobilehost.SlimeNative`.
 * Uses `GetDirectBufferAddress` when given a direct `ByteBuffer` and strict
 * bounds validation on all byte arrays and handles.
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
    MobileHost *h = unwrap(handle);
    return h ? (jint)mobile_host_doc_backspace(h) : 2;
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_docUndo(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    return h ? (jint)mobile_host_doc_undo(h) : 2;
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_docRedo(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    return h ? (jint)mobile_host_doc_redo(h) : 2;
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
    MobileHost *h = unwrap(handle);
    return (h && mobile_host_doc_dirty(h) != 0u) ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_saveAtomic(JNIEnv *env, jclass cls, jlong handle, jint fault_stage) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    if (!h) return -22;
    uint64_t csum = 0;
    return (jint)mobile_host_save_atomic(h, (int)fault_stage, &csum);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_recoverWrite(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    return h ? (jint)mobile_host_recover_write(h) : 2;
}

JNIEXPORT jbyteArray JNICALL
Java_com_slime_mobilehost_SlimeNative_snapshotEncode(JNIEnv *env, jclass cls, jlong handle) {
    (void)cls;
    MobileHost *h = unwrap(handle);
    if (!h) return NULL;
    uint8_t snap[MOBILE_SNAP_MAX];
    size_t n = mobile_host_snapshot_encode(h, snap, sizeof(snap));
    jbyteArray out = (*env)->NewByteArray(env, (jsize)n);
    if (out && n > 0) {
        (*env)->SetByteArrayRegion(env, out, 0, (jsize)n, (const jbyte *)snap);
    }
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
Java_com_slime_mobilehost_SlimeNative_reopenOffline(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    return h ? (jint)mobile_host_reopen_offline(h) : -22;
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_setLifecycle(JNIEnv *env, jclass cls, jlong handle, jint phase) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    if (h) mobile_host_set_lifecycle(h, (uint32_t)phase);
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_setBatteryPressure(JNIEnv *env, jclass cls, jlong handle, jint level) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    if (h) mobile_host_set_battery_pressure(h, (uint32_t)level);
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_onRotation(JNIEnv *env, jclass cls, jlong handle, jfloat w, jfloat h_px, jint orient) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    if (h) mobile_host_on_rotation(h, w, h_px, (uint32_t)orient);
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_onDeviceLoss(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    if (h) mobile_host_on_device_loss(h);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_resumeJobFallback(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    return h ? (jint)mobile_host_resume_job_fallback(h) : 10;
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_focusSet(JNIEnv *env, jclass cls, jlong handle, jint ctrl_id) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    return h ? (jint)mobile_host_focus_set(h, (uint32_t)ctrl_id) : 0;
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_focusGet(JNIEnv *env, jclass cls, jlong handle) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    return h ? (jint)mobile_host_focus_get(h) : 0;
}

JNIEXPORT void JNICALL
Java_com_slime_mobilehost_SlimeNative_capSet(JNIEnv *env, jclass cls, jlong handle, jint cap_id, jint status) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    if (h) (void)mobile_host_cap_set(h, (uint32_t)cap_id, (uint32_t)status);
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_gameStep(JNIEnv *env, jclass cls, jlong handle, jfloat tx, jint dt_ms) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    return h ? (jint)mobile_host_game_step(h, tx, (uint32_t)dt_ms) : 0;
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
    int rc = mobile_host_export_crash_replay(h, reason, path);
    (*env)->ReleaseStringUTFChars(env, reason_j, reason);
    (*env)->ReleaseStringUTFChars(env, path_j, path);
    return (jint)rc;
}
