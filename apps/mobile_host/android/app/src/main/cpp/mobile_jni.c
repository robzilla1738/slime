#include <jni.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "mobile_bridge.h"

#define MOBILE_LAYOUT_FLOATS 51

static jint float_to_jint_bits(float v) {
    uint32_t bits = 0;
    memcpy(&bits, &v, sizeof(bits));
    return (jint)bits;
}

static void pack_box(jfloat *dst, MobileLayoutBox b) {
    dst[0] = b.x;
    dst[1] = b.y;
    dst[2] = b.w;
    dst[3] = b.h;
}

static MobileLayoutBox unpack_box(const jfloat *src) {
    MobileLayoutBox b = { src[0], src[1], src[2], src[3] };
    return b;
}

static void pack_layout(jfloat out[MOBILE_LAYOUT_FLOATS], const MobileHostLayout *l) {
    pack_box(out + 0, l->header);
    pack_box(out + 4, l->tab_notes);
    pack_box(out + 8, l->tab_compute);
    pack_box(out + 12, l->tab_game);
    pack_box(out + 16, l->editor);
    pack_box(out + 20, l->save_btn);
    pack_box(out + 24, l->undo_btn);
    pack_box(out + 28, l->redo_btn);
    pack_box(out + 32, l->compute_canvas);
    pack_box(out + 36, l->run_job_btn);
    pack_box(out + 40, l->cancel_job_btn);
    pack_box(out + 44, l->cap_btn);
    out[48] = l->content_bottom;
    out[49] = l->min_target_pt;
    out[50] = (jfloat)l->orientation;
}

static MobileHostLayout unpack_layout(const jfloat in[MOBILE_LAYOUT_FLOATS]) {
    MobileHostLayout l = {
        .header = unpack_box(in + 0),
        .tab_notes = unpack_box(in + 4),
        .tab_compute = unpack_box(in + 8),
        .tab_game = unpack_box(in + 12),
        .editor = unpack_box(in + 16),
        .save_btn = unpack_box(in + 20),
        .undo_btn = unpack_box(in + 24),
        .redo_btn = unpack_box(in + 28),
        .compute_canvas = unpack_box(in + 32),
        .run_job_btn = unpack_box(in + 36),
        .cancel_job_btn = unpack_box(in + 40),
        .cap_btn = unpack_box(in + 44),
        .content_bottom = in[48],
        .min_target_pt = in[49],
        .orientation = in[50] >= 0.5f ? 1u : 0u,
    };
    return l;
}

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

JNIEXPORT jintArray JNICALL
Java_com_slime_mobilehost_SlimeNative_gameSummary(JNIEnv *env, jclass cls, jlong handle) {
    (void)cls;
    MobileHost *h = unwrap(handle);
    if (!h) return NULL;
    MobileHostGameSummary s = mobile_host_game_summary(h);
    jint vals[10] = {
        float_to_jint_bits(s.paddle_x),
        float_to_jint_bits(s.ball_x),
        float_to_jint_bits(s.ball_y),
        float_to_jint_bits(s.ball_vx),
        float_to_jint_bits(s.ball_vy),
        (jint)s.score,
        (jint)s.lives,
        (jint)s.ticks,
        (jint)s.paused,
        (jint)s.game_over,
    };
    jintArray out = (*env)->NewIntArray(env, 10);
    if (out) (*env)->SetIntArrayRegion(env, out, 0, 10, vals);
    return out;
}

JNIEXPORT jfloatArray JNICALL
Java_com_slime_mobilehost_SlimeNative_computeLayout(
    JNIEnv *env,
    jclass cls,
    jfloat width,
    jfloat height,
    jfloat safe_top,
    jfloat safe_bottom,
    jfloat safe_left,
    jfloat safe_right,
    jfloat keyboard_inset,
    jfloat font_scale,
    jint orientation) {
    (void)cls;
    uint32_t orient = orientation > 0 ? 1u : 0u;
    MobileHostLayout l = mobile_host_compute_layout(
        width, height, safe_top, safe_bottom, safe_left, safe_right,
        keyboard_inset, font_scale, orient);
    jfloat vals[MOBILE_LAYOUT_FLOATS];
    pack_layout(vals, &l);
    jfloatArray out = (*env)->NewFloatArray(env, MOBILE_LAYOUT_FLOATS);
    if (out) (*env)->SetFloatArrayRegion(env, out, 0, MOBILE_LAYOUT_FLOATS, vals);
    return out;
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_hitTest(
    JNIEnv *env,
    jclass cls,
    jfloatArray layout_j,
    jint active_tab,
    jfloat x,
    jfloat y) {
    (void)cls;
    if (!layout_j || active_tab < 0) return 0;
    if ((*env)->GetArrayLength(env, layout_j) != MOBILE_LAYOUT_FLOATS) return 0;
    jfloat vals[MOBILE_LAYOUT_FLOATS];
    (*env)->GetFloatArrayRegion(env, layout_j, 0, MOBILE_LAYOUT_FLOATS, vals);
    MobileHostLayout l = unpack_layout(vals);
    return (jint)mobile_host_hit_test(&l, (uint32_t)active_tab, x, y);
}

JNIEXPORT jintArray JNICALL
Java_com_slime_mobilehost_SlimeNative_a11yRole(
    JNIEnv *env,
    jclass cls,
    jlong handle,
    jfloatArray layout_j,
    jint control_id) {
    (void)cls;
    MobileHost *h = unwrap(handle);
    if (!h || !layout_j || control_id < 0) return NULL;
    if ((*env)->GetArrayLength(env, layout_j) != MOBILE_LAYOUT_FLOATS) return NULL;
    jfloat vals[MOBILE_LAYOUT_FLOATS];
    (*env)->GetFloatArrayRegion(env, layout_j, 0, MOBILE_LAYOUT_FLOATS, vals);
    MobileHostLayout l = unpack_layout(vals);
    uint32_t focused = 0;
    uint32_t enabled = 0;
    MobileLayoutBox box = { 0 };
    uint32_t role = mobile_host_a11y_role(h, &l, (uint32_t)control_id, &focused, &enabled, &box);
    jint out_vals[7] = {
        (jint)role,
        (jint)focused,
        (jint)enabled,
        float_to_jint_bits(box.x),
        float_to_jint_bits(box.y),
        float_to_jint_bits(box.w),
        float_to_jint_bits(box.h),
    };
    jintArray out = (*env)->NewIntArray(env, 7);
    if (out) (*env)->SetIntArrayRegion(env, out, 0, 7, out_vals);
    return out;
}

JNIEXPORT jint JNICALL
Java_com_slime_mobilehost_SlimeNative_capRequest(JNIEnv *env, jclass cls, jlong handle, jint cap_id) {
    (void)env; (void)cls;
    MobileHost *h = unwrap(handle);
    if (!h || cap_id < 0 || cap_id >= 6) return (jint)MOBILE_CAP_UNAVAILABLE;
    return (jint)mobile_host_cap_request(h, (uint32_t)cap_id);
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
