#include <jni.h>
#include <stdint.h>
#include <stdlib.h>

#include "ui_kit.h"

/*
 * Checked JNI bridge for org.slime.uikit.UiKitNative over Slime-compiled libui_kit.a.
 * All slice borrows stay confined strictly to a single synchronous call.
 */

static SlimeSlice_U32 u32_ro(const jint *p, jsize n) {
    SlimeSlice_U32 s = { (const uint32_t *)p, (size_t)n };
    return s;
}

static SlimeMutSlice_U32 u32_rw(jint *p, jsize n) {
    SlimeMutSlice_U32 s = { (uint32_t *)p, (size_t)n };
    return s;
}

static SlimeSlice_U8 u8_ro(const jbyte *p, jsize n) {
    SlimeSlice_U8 s = { (const uint8_t *)p, (size_t)n };
    return s;
}

static SlimeMutSlice_U8 u8_rw(jbyte *p, jsize n) {
    SlimeMutSlice_U8 s = { (uint8_t *)p, (size_t)n };
    return s;
}

static SlimeSlice_F32 f32_ro(const jfloat *p, jsize n) {
    SlimeSlice_F32 s = { (const float *)p, (size_t)n };
    return s;
}

static SlimeMutSlice_F32 f32_rw(jfloat *p, jsize n) {
    SlimeMutSlice_F32 s = { (float *)p, (size_t)n };
    return s;
}

static jintArray make_pair(JNIEnv *env, uint32_t a, uint32_t b) {
    jint out[2] = { (jint)a, (jint)b };
    jintArray arr = (*env)->NewIntArray(env, 2);
    if (arr) (*env)->SetIntArrayRegion(env, arr, 0, 2, out);
    return arr;
}

/* --- Ledger ABI --- */

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_uiWords(JNIEnv *env, jclass cls, jint size) {
    (void)env; (void)cls;
    return size < 0 ? 0 : (jint)ui_words((uint32_t)size);
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_uiInit(JNIEnv *env, jclass cls, jintArray state, jint size) {
    (void)cls;
    if (!state || size < 0) return JNI_FALSE;
    jsize n = (*env)->GetArrayLength(env, state);
    jint *p = (*env)->GetIntArrayElements(env, state, NULL);
    if (!p) return JNI_FALSE;
    uint32_t ok = ui_init(u32_rw(p, n), (uint32_t)size);
    (*env)->ReleaseIntArrayElements(env, state, p, ok ? 0 : JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_uiValidate(JNIEnv *env, jclass cls, jintArray state) {
    (void)cls;
    if (!state) return JNI_FALSE;
    jsize n = (*env)->GetArrayLength(env, state);
    jint *p = (*env)->GetIntArrayElements(env, state, NULL);
    if (!p) return JNI_FALSE;
    uint32_t ok = ui_validate(u32_ro(p, n));
    (*env)->ReleaseIntArrayElements(env, state, p, JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_uiGet(JNIEnv *env, jclass cls, jintArray state, jint field, jint arg) {
    (void)cls;
    if (!state) return 0;
    jsize n = (*env)->GetArrayLength(env, state);
    jint *p = (*env)->GetIntArrayElements(env, state, NULL);
    if (!p) return 0;
    uint32_t v = ui_get(u32_ro(p, n), (uint32_t)field, (uint32_t)arg);
    (*env)->ReleaseIntArrayElements(env, state, p, JNI_ABORT);
    return (jint)v;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_uiSend(JNIEnv *env, jclass cls, jintArray state, jint msg, jint a, jint b) {
    (void)cls;
    if (!state) return JNI_FALSE;
    jsize n = (*env)->GetArrayLength(env, state);
    jint *p = (*env)->GetIntArrayElements(env, state, NULL);
    if (!p) return JNI_FALSE;
    uint32_t ok = ui_send(u32_rw(p, n), (uint32_t)msg, (uint32_t)a, (uint32_t)b);
    (*env)->ReleaseIntArrayElements(env, state, p, ok ? 0 : JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

/* --- FNV-1a64 --- */

JNIEXPORT jintArray JNICALL Java_org_slime_uikit_UiKitNative_fnvU32(JNIEnv *env, jclass cls, jintArray data) {
    (void)cls;
    if (!data) return make_pair(env, 0, 0);
    jsize n = (*env)->GetArrayLength(env, data);
    jint *p = (*env)->GetIntArrayElements(env, data, NULL);
    if (!p) return make_pair(env, 0, 0);
    uint32_t lo = uikit_fnv_u32_lo(u32_ro(p, n));
    uint32_t hi = uikit_fnv_u32_hi(u32_ro(p, n));
    (*env)->ReleaseIntArrayElements(env, data, p, JNI_ABORT);
    return make_pair(env, lo, hi);
}

JNIEXPORT jintArray JNICALL Java_org_slime_uikit_UiKitNative_fnvU8(JNIEnv *env, jclass cls, jbyteArray data) {
    (void)cls;
    if (!data) return make_pair(env, 0, 0);
    jsize n = (*env)->GetArrayLength(env, data);
    jbyte *p = (*env)->GetByteArrayElements(env, data, NULL);
    if (!p) return make_pair(env, 0, 0);
    uint32_t lo = uikit_fnv_u8_lo(u8_ro(p, n));
    uint32_t hi = uikit_fnv_u8_hi(u8_ro(p, n));
    (*env)->ReleaseByteArrayElements(env, data, p, JNI_ABORT);
    return make_pair(env, lo, hi);
}

/* --- Layout --- */

JNIEXPORT jintArray JNICALL Java_org_slime_uikit_UiKitNative_virtualWindow(
    JNIEnv *env, jclass cls, jint total, jfloat rowH, jfloat scrollY, jfloat viewH, jint overscan
) {
    (void)cls;
    uint32_t pair[2] = { 0, 0 };
    SlimeMutSlice_U32 out = { pair, 2 };
    uikit_virtual_window((uint32_t)(total < 0 ? 0 : total), rowH, scrollY, viewH, (uint32_t)(overscan < 0 ? 0 : overscan), out);
    return make_pair(env, pair[0], pair[1]);
}

JNIEXPORT jfloatArray JNICALL Java_org_slime_uikit_UiKitNative_layoutFlex(
    JNIEnv *env, jclass cls,
    jfloatArray sizes, jfloatArray grows, jfloatArray mins, jfloatArray maxs,
    jfloat cx, jfloat cy, jfloat cw, jfloat ch, jfloat gap,
    jint dir, jint align, jint justify, jboolean rtl, jfloat dpiScale
) {
    (void)cls;
    if (!sizes || !grows || !mins || !maxs) return NULL;
    jsize n = (*env)->GetArrayLength(env, sizes);
    if (n <= 0 || (*env)->GetArrayLength(env, grows) < n || (*env)->GetArrayLength(env, mins) < n || (*env)->GetArrayLength(env, maxs) < n) {
        return NULL;
    }
    jfloat *ps = (*env)->GetFloatArrayElements(env, sizes, NULL);
    jfloat *pg = (*env)->GetFloatArrayElements(env, grows, NULL);
    jfloat *pmn = (*env)->GetFloatArrayElements(env, mins, NULL);
    jfloat *pmx = (*env)->GetFloatArrayElements(env, maxs, NULL);
    jfloat *out = (jfloat *)calloc((size_t)n * 4u, sizeof(jfloat));
    if (!ps || !pg || !pmn || !pmx || !out) {
        if (ps) (*env)->ReleaseFloatArrayElements(env, sizes, ps, JNI_ABORT);
        if (pg) (*env)->ReleaseFloatArrayElements(env, grows, pg, JNI_ABORT);
        if (pmn) (*env)->ReleaseFloatArrayElements(env, mins, pmn, JNI_ABORT);
        if (pmx) (*env)->ReleaseFloatArrayElements(env, maxs, pmx, JNI_ABORT);
        free(out);
        return NULL;
    }
    uikit_layout_flex(
        f32_ro(ps, n), f32_ro(pg, n), f32_ro(pmn, n), f32_ro(pmx, n),
        f32_rw(out, n * 4), cx, cy, cw, ch, gap,
        (uint32_t)dir, (uint32_t)align, (uint32_t)justify, rtl ? 1u : 0u, dpiScale
    );
    (*env)->ReleaseFloatArrayElements(env, sizes, ps, JNI_ABORT);
    (*env)->ReleaseFloatArrayElements(env, grows, pg, JNI_ABORT);
    (*env)->ReleaseFloatArrayElements(env, mins, pmn, JNI_ABORT);
    (*env)->ReleaseFloatArrayElements(env, maxs, pmx, JNI_ABORT);
    jfloatArray res = (*env)->NewFloatArray(env, n * 4);
    if (res) (*env)->SetFloatArrayRegion(env, res, 0, n * 4, out);
    free(out);
    return res;
}

/* --- Widgets & Theme --- */

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_widgetsWords(JNIEnv *env, jclass cls, jint cap) {
    (void)env; (void)cls;
    return cap < 0 ? 0 : (jint)uikit_widgets_words((uint32_t)cap);
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_widgetsInit(JNIEnv *env, jclass cls, jintArray buf, jint cap) {
    (void)cls;
    if (!buf || cap <= 0) return JNI_FALSE;
    jsize n = (*env)->GetArrayLength(env, buf);
    jint *p = (*env)->GetIntArrayElements(env, buf, NULL);
    if (!p) return JNI_FALSE;
    uint32_t ok = uikit_widgets_init(u32_rw(p, n), (uint32_t)cap);
    (*env)->ReleaseIntArrayElements(env, buf, p, ok ? 0 : JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_widgetsSet(
    JNIEnv *env, jclass cls, jintArray buf, jint idx, jint id, jint parent, jint role,
    jint flags, jint value, jint minV, jint maxV, jint tab
) {
    (void)cls;
    if (!buf || idx < 0) return JNI_FALSE;
    jsize n = (*env)->GetArrayLength(env, buf);
    jint *p = (*env)->GetIntArrayElements(env, buf, NULL);
    if (!p) return JNI_FALSE;
    uint32_t ok = uikit_widgets_set(
        u32_rw(p, n), (uint32_t)idx, (uint32_t)id, (uint32_t)parent, (uint32_t)role,
        (uint32_t)flags, (uint32_t)value, (uint32_t)minV, (uint32_t)maxV, (uint32_t)tab
    );
    (*env)->ReleaseIntArrayElements(env, buf, p, ok ? 0 : JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_widgetsSetFocus(JNIEnv *env, jclass cls, jintArray buf, jint id) {
    (void)cls;
    if (!buf) return JNI_FALSE;
    jsize n = (*env)->GetArrayLength(env, buf);
    jint *p = (*env)->GetIntArrayElements(env, buf, NULL);
    if (!p) return JNI_FALSE;
    uint32_t ok = uikit_widgets_set_focus(u32_rw(p, n), (uint32_t)id);
    (*env)->ReleaseIntArrayElements(env, buf, p, ok ? 0 : JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_widgetsTab(JNIEnv *env, jclass cls, jintArray buf, jboolean rev) {
    (void)cls;
    if (!buf) return 0;
    jsize n = (*env)->GetArrayLength(env, buf);
    jint *p = (*env)->GetIntArrayElements(env, buf, NULL);
    if (!p) return 0;
    uint32_t next = uikit_widgets_tab(u32_rw(p, n), rev ? 1u : 0u);
    (*env)->ReleaseIntArrayElements(env, buf, p, 0);
    return (jint)next;
}

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_widgetsEscapeModal(JNIEnv *env, jclass cls, jintArray buf) {
    (void)cls;
    if (!buf) return 0;
    jsize n = (*env)->GetArrayLength(env, buf);
    jint *p = (*env)->GetIntArrayElements(env, buf, NULL);
    if (!p) return 0;
    uint32_t id = uikit_widgets_escape_modal(u32_rw(p, n));
    (*env)->ReleaseIntArrayElements(env, buf, p, 0);
    return (jint)id;
}

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_widgetsGet(JNIEnv *env, jclass cls, jintArray buf, jint idx, jint field) {
    (void)cls;
    if (!buf) return 0;
    jsize n = (*env)->GetArrayLength(env, buf);
    jint *p = (*env)->GetIntArrayElements(env, buf, NULL);
    if (!p) return 0;
    uint32_t v = uikit_widgets_get(u32_ro(p, n), (uint32_t)idx, (uint32_t)field);
    (*env)->ReleaseIntArrayElements(env, buf, p, JNI_ABORT);
    return (jint)v;
}

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_themeRgba(JNIEnv *env, jclass cls, jint themeId, jint tokenId) {
    (void)env; (void)cls;
    return (jint)uikit_theme_rgba((uint32_t)themeId, (uint32_t)tokenId);
}

/* --- Rich Text --- */

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_rtMetaWords(JNIEnv *env, jclass cls, jint cap, jint spans, jint undos) {
    (void)env; (void)cls;
    if (cap <= 0 || spans < 0 || undos < 0) return 0;
    return (jint)uikit_rt_meta_words((uint32_t)cap, (uint32_t)spans, (uint32_t)undos);
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_rtInit(JNIEnv *env, jclass cls, jbyteArray text, jintArray meta, jint spans, jint undos) {
    (void)cls;
    if (!text || !meta || spans < 0 || undos < 0) return JNI_FALSE;
    jsize tn = (*env)->GetArrayLength(env, text);
    jsize mn = (*env)->GetArrayLength(env, meta);
    jbyte *tp = (*env)->GetByteArrayElements(env, text, NULL);
    jint *mp = (*env)->GetIntArrayElements(env, meta, NULL);
    if (!tp || !mp) {
        if (tp) (*env)->ReleaseByteArrayElements(env, text, tp, JNI_ABORT);
        if (mp) (*env)->ReleaseIntArrayElements(env, meta, mp, JNI_ABORT);
        return JNI_FALSE;
    }
    uint32_t ok = uikit_rt_init(u8_rw(tp, tn), u32_rw(mp, mn), (uint32_t)spans, (uint32_t)undos);
    (*env)->ReleaseByteArrayElements(env, text, tp, ok ? 0 : JNI_ABORT);
    (*env)->ReleaseIntArrayElements(env, meta, mp, ok ? 0 : JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

static jboolean rt_mutate_bytes(JNIEnv *env, jbyteArray text, jintArray meta, jbyteArray utf8, int commit) {
    if (!text || !meta || !utf8) return JNI_FALSE;
    jsize tn = (*env)->GetArrayLength(env, text);
    jsize mn = (*env)->GetArrayLength(env, meta);
    jsize un = (*env)->GetArrayLength(env, utf8);
    jbyte *tp = (*env)->GetByteArrayElements(env, text, NULL);
    jint *mp = (*env)->GetIntArrayElements(env, meta, NULL);
    jbyte *up = (*env)->GetByteArrayElements(env, utf8, NULL);
    if (!tp || !mp || !up) {
        if (tp) (*env)->ReleaseByteArrayElements(env, text, tp, JNI_ABORT);
        if (mp) (*env)->ReleaseIntArrayElements(env, meta, mp, JNI_ABORT);
        if (up) (*env)->ReleaseByteArrayElements(env, utf8, up, JNI_ABORT);
        return JNI_FALSE;
    }
    uint32_t ok = commit
        ? uikit_rt_commit_preedit(u8_rw(tp, tn), u32_rw(mp, mn), u8_ro(up, un))
        : uikit_rt_insert(u8_rw(tp, tn), u32_rw(mp, mn), u8_ro(up, un));
    (*env)->ReleaseByteArrayElements(env, text, tp, ok ? 0 : JNI_ABORT);
    (*env)->ReleaseIntArrayElements(env, meta, mp, ok ? 0 : JNI_ABORT);
    (*env)->ReleaseByteArrayElements(env, utf8, up, JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_rtInsert(JNIEnv *env, jclass cls, jbyteArray t, jintArray m, jbyteArray u) {
    (void)cls; return rt_mutate_bytes(env, t, m, u, 0);
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_rtCommitPreedit(JNIEnv *env, jclass cls, jbyteArray t, jintArray m, jbyteArray u) {
    (void)cls; return rt_mutate_bytes(env, t, m, u, 1);
}

static jboolean rt_simple_op(JNIEnv *env, jbyteArray text, jintArray meta, int op) {
    if (!text || !meta) return JNI_FALSE;
    jsize tn = (*env)->GetArrayLength(env, text);
    jsize mn = (*env)->GetArrayLength(env, meta);
    jbyte *tp = (*env)->GetByteArrayElements(env, text, NULL);
    jint *mp = (*env)->GetIntArrayElements(env, meta, NULL);
    if (!tp || !mp) {
        if (tp) (*env)->ReleaseByteArrayElements(env, text, tp, JNI_ABORT);
        if (mp) (*env)->ReleaseIntArrayElements(env, meta, mp, JNI_ABORT);
        return JNI_FALSE;
    }
    uint32_t ok = 0;
    if (op == 0) ok = uikit_rt_backspace(u8_rw(tp, tn), u32_rw(mp, mn));
    else if (op == 1) ok = uikit_rt_undo(u8_rw(tp, tn), u32_rw(mp, mn));
    else if (op == 2) ok = uikit_rt_redo(u8_rw(tp, tn), u32_rw(mp, mn));
    (*env)->ReleaseByteArrayElements(env, text, tp, ok ? 0 : JNI_ABORT);
    (*env)->ReleaseIntArrayElements(env, meta, mp, ok ? 0 : JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_rtBackspace(JNIEnv *env, jclass cls, jbyteArray t, jintArray m) {
    (void)cls; return rt_simple_op(env, t, m, 0);
}
JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_rtUndo(JNIEnv *env, jclass cls, jbyteArray t, jintArray m) {
    (void)cls; return rt_simple_op(env, t, m, 1);
}
JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_rtRedo(JNIEnv *env, jclass cls, jbyteArray t, jintArray m) {
    (void)cls; return rt_simple_op(env, t, m, 2);
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_rtSetPreedit(JNIEnv *env, jclass cls, jintArray m, jint len, jint cur) {
    (void)cls;
    if (!m || len < 0 || cur < 0) return JNI_FALSE;
    jsize mn = (*env)->GetArrayLength(env, m);
    jint *mp = (*env)->GetIntArrayElements(env, m, NULL);
    if (!mp) return JNI_FALSE;
    uint32_t ok = uikit_rt_set_preedit(u32_rw(mp, mn), (uint32_t)len, (uint32_t)cur);
    (*env)->ReleaseIntArrayElements(env, m, mp, ok ? 0 : JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_rtCancelPreedit(JNIEnv *env, jclass cls, jintArray m) {
    (void)cls;
    if (!m) return JNI_FALSE;
    jsize mn = (*env)->GetArrayLength(env, m);
    jint *mp = (*env)->GetIntArrayElements(env, m, NULL);
    if (!mp) return JNI_FALSE;
    uint32_t ok = uikit_rt_cancel_preedit(u32_rw(mp, mn));
    (*env)->ReleaseIntArrayElements(env, m, mp, 0);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_rtToggleStyle(JNIEnv *env, jclass cls, jintArray m, jint s, jint e, jint flag, jint link) {
    (void)cls;
    if (!m || s < 0 || e < 0) return JNI_FALSE;
    jsize mn = (*env)->GetArrayLength(env, m);
    jint *mp = (*env)->GetIntArrayElements(env, m, NULL);
    if (!mp) return JNI_FALSE;
    uint32_t ok = uikit_rt_toggle_style(u32_rw(mp, mn), (uint32_t)s, (uint32_t)e, (uint32_t)flag, (uint32_t)link);
    (*env)->ReleaseIntArrayElements(env, m, mp, ok ? 0 : JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_rtDir(JNIEnv *env, jclass cls, jbyteArray t, jintArray m) {
    (void)cls;
    if (!t || !m) return 0;
    jsize tn = (*env)->GetArrayLength(env, t);
    jsize mn = (*env)->GetArrayLength(env, m);
    jbyte *tp = (*env)->GetByteArrayElements(env, t, NULL);
    jint *mp = (*env)->GetIntArrayElements(env, m, NULL);
    if (!tp || !mp) {
        if (tp) (*env)->ReleaseByteArrayElements(env, t, tp, JNI_ABORT);
        if (mp) (*env)->ReleaseIntArrayElements(env, m, mp, JNI_ABORT);
        return 0;
    }
    uint32_t d = uikit_rt_dir(u8_ro(tp, tn), u32_ro(mp, mn));
    (*env)->ReleaseByteArrayElements(env, t, tp, JNI_ABORT);
    (*env)->ReleaseIntArrayElements(env, m, mp, JNI_ABORT);
    return (jint)d;
}

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_rtGet(JNIEnv *env, jclass cls, jintArray m, jint field) {
    (void)cls;
    if (!m) return 0;
    jsize mn = (*env)->GetArrayLength(env, m);
    jint *mp = (*env)->GetIntArrayElements(env, m, NULL);
    if (!mp) return 0;
    uint32_t v = uikit_rt_get(u32_ro(mp, mn), (uint32_t)field);
    (*env)->ReleaseIntArrayElements(env, m, mp, JNI_ABORT);
    return (jint)v;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_rtValidate(JNIEnv *env, jclass cls, jbyteArray t, jintArray m) {
    (void)cls;
    if (!t || !m) return JNI_FALSE;
    jsize tn = (*env)->GetArrayLength(env, t);
    jsize mn = (*env)->GetArrayLength(env, m);
    jbyte *tp = (*env)->GetByteArrayElements(env, t, NULL);
    jint *mp = (*env)->GetIntArrayElements(env, m, NULL);
    if (!tp || !mp) {
        if (tp) (*env)->ReleaseByteArrayElements(env, t, tp, JNI_ABORT);
        if (mp) (*env)->ReleaseIntArrayElements(env, m, mp, JNI_ABORT);
        return JNI_FALSE;
    }
    uint32_t ok = uikit_rt_validate(u8_ro(tp, tn), u32_ro(mp, mn));
    (*env)->ReleaseByteArrayElements(env, t, tp, JNI_ABORT);
    (*env)->ReleaseIntArrayElements(env, m, mp, JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

/* --- Form Validation --- */

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_validateInt(JNIEnv *env, jclass cls, jbyteArray utf8, jint lo, jint hi, jboolean req) {
    (void)cls;
    if (!utf8) return 1;
    jsize n = (*env)->GetArrayLength(env, utf8);
    jbyte *p = (*env)->GetByteArrayElements(env, utf8, NULL);
    if (!p) return 1;
    uint32_t err = uikit_validate_int(u8_ro(p, n), lo, hi, req ? 1u : 0u);
    (*env)->ReleaseByteArrayElements(env, utf8, p, JNI_ABORT);
    return (jint)err;
}

static jint val_str_op(JNIEnv *env, jbyteArray utf8, jboolean req, int op) {
    if (!utf8) return 1;
    jsize n = (*env)->GetArrayLength(env, utf8);
    jbyte *p = (*env)->GetByteArrayElements(env, utf8, NULL);
    if (!p) return 1;
    uint32_t err = 1;
    if (op == 0) err = uikit_validate_email(u8_ro(p, n), req ? 1u : 0u);
    else if (op == 1) err = uikit_validate_slug(u8_ro(p, n), req ? 1u : 0u);
    else if (op == 2) err = uikit_validate_url(u8_ro(p, n), req ? 1u : 0u);
    (*env)->ReleaseByteArrayElements(env, utf8, p, JNI_ABORT);
    return (jint)err;
}

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_validateEmail(JNIEnv *env, jclass cls, jbyteArray u, jboolean r) { (void)cls; return val_str_op(env, u, r, 0); }
JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_validateSlug(JNIEnv *env, jclass cls, jbyteArray u, jboolean r) { (void)cls; return val_str_op(env, u, r, 1); }
JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_validateUrl(JNIEnv *env, jclass cls, jbyteArray u, jboolean r) { (void)cls; return val_str_op(env, u, r, 2); }

/* --- Chart & Animation --- */

JNIEXPORT jfloatArray JNICALL Java_org_slime_uikit_UiKitNative_chartBars(
    JNIEnv *env, jclass cls, jfloatArray vals, jfloat w, jfloat h, jfloat pad, jboolean rtl, jint activeIdx
) {
    (void)cls;
    if (!vals) return NULL;
    jsize n = (*env)->GetArrayLength(env, vals);
    jfloat *vp = (*env)->GetFloatArrayElements(env, vals, NULL);
    jfloat *out = (jfloat *)calloc((size_t)(n > 0 ? n : 1) * 6u, sizeof(jfloat));
    float stats[4] = { 0, 0, 0, 0 };
    if (!vp || !out) {
        if (vp) (*env)->ReleaseFloatArrayElements(env, vals, vp, JNI_ABORT);
        free(out);
        return NULL;
    }
    SlimeMutSlice_F32 st = { stats, 4 };
    uikit_chart_bars(f32_ro(vp, n), w, h, pad, rtl ? 1u : 0u, (uint32_t)activeIdx, f32_rw(out, n * 6), st);
    (*env)->ReleaseFloatArrayElements(env, vals, vp, JNI_ABORT);
    jfloatArray res = (*env)->NewFloatArray(env, n * 6);
    if (res) (*env)->SetFloatArrayRegion(env, res, 0, n * 6, out);
    free(out);
    return res;
}

JNIEXPORT jfloatArray JNICALL Java_org_slime_uikit_UiKitNative_springStep(
    JNIEnv *env, jclass cls, jfloat pos, jfloat vel, jfloat target, jfloat stiff, jfloat damp, jint dtUs, jboolean reduced
) {
    (void)cls;
    float out[3] = { 0, 0, 0 };
    SlimeMutSlice_F32 s = { out, 3 };
    uikit_spring_step(pos, vel, target, stiff, damp, (uint32_t)(dtUs < 0 ? 0 : dtUs), reduced ? 1u : 0u, s);
    jfloatArray res = (*env)->NewFloatArray(env, 3);
    if (res) (*env)->SetFloatArrayRegion(env, res, 0, 3, out);
    return res;
}

/* --- Search --- */

JNIEXPORT jintArray JNICALL Java_org_slime_uikit_UiKitNative_searchPacked(
    JNIEnv *env, jclass cls, jbyteArray hay, jintArray off, jint count, jbyteArray needle, jboolean fuzzy, jint maxOut
) {
    (void)cls;
    if (!hay || !off || !needle || count < 0 || maxOut <= 0) return NULL;
    jsize hn = (*env)->GetArrayLength(env, hay);
    jsize on = (*env)->GetArrayLength(env, off);
    jsize nn = (*env)->GetArrayLength(env, needle);
    jbyte *hp = (*env)->GetByteArrayElements(env, hay, NULL);
    jint *op = (*env)->GetIntArrayElements(env, off, NULL);
    jbyte *np = (*env)->GetByteArrayElements(env, needle, NULL);
    jint *out = (jint *)calloc((size_t)maxOut, sizeof(jint));
    if (!hp || !op || !np || !out) {
        if (hp) (*env)->ReleaseByteArrayElements(env, hay, hp, JNI_ABORT);
        if (op) (*env)->ReleaseIntArrayElements(env, off, op, JNI_ABORT);
        if (np) (*env)->ReleaseByteArrayElements(env, needle, np, JNI_ABORT);
        free(out);
        return NULL;
    }
    uint32_t hits = uikit_search_packed(
        u8_ro(hp, hn), u32_ro(op, on), (uint32_t)count, u8_ro(np, nn), fuzzy ? 1u : 0u, u32_rw(out, maxOut)
    );
    (*env)->ReleaseByteArrayElements(env, hay, hp, JNI_ABORT);
    (*env)->ReleaseIntArrayElements(env, off, op, JNI_ABORT);
    (*env)->ReleaseByteArrayElements(env, needle, np, JNI_ABORT);
    jintArray res = (*env)->NewIntArray(env, (jsize)hits);
    if (res && hits > 0) (*env)->SetIntArrayRegion(env, res, 0, (jsize)hits, out);
    free(out);
    return res;
}

/* --- Replay Journal --- */

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_replayWords(JNIEnv *env, jclass cls, jint maxEvents) {
    (void)env; (void)cls;
    return maxEvents <= 0 ? 0 : (jint)uikit_replay_words((uint32_t)maxEvents);
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_replayInit(JNIEnv *env, jclass cls, jintArray buf, jint app, jint maxEv, jint lo, jint hi) {
    (void)cls;
    if (!buf || maxEv <= 0) return JNI_FALSE;
    jsize n = (*env)->GetArrayLength(env, buf);
    jint *p = (*env)->GetIntArrayElements(env, buf, NULL);
    if (!p) return JNI_FALSE;
    uint32_t ok = uikit_replay_init(u32_rw(p, n), (uint32_t)app, (uint32_t)maxEv, (uint32_t)lo, (uint32_t)hi);
    (*env)->ReleaseIntArrayElements(env, buf, p, ok ? 0 : JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_replayPush(JNIEnv *env, jclass cls, jintArray buf, jint tick, jint kind, jint target, jint a, jint b, jint c, jint aux) {
    (void)cls;
    if (!buf) return JNI_FALSE;
    jsize n = (*env)->GetArrayLength(env, buf);
    jint *p = (*env)->GetIntArrayElements(env, buf, NULL);
    if (!p) return JNI_FALSE;
    uint32_t ok = uikit_replay_push(u32_rw(p, n), (uint32_t)tick, (uint32_t)kind, (uint32_t)target, (uint32_t)a, (uint32_t)b, (uint32_t)c, (uint32_t)aux);
    (*env)->ReleaseIntArrayElements(env, buf, p, ok ? 0 : JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_replayValidate(JNIEnv *env, jclass cls, jintArray buf) {
    (void)cls;
    if (!buf) return JNI_FALSE;
    jsize n = (*env)->GetArrayLength(env, buf);
    jint *p = (*env)->GetIntArrayElements(env, buf, NULL);
    if (!p) return JNI_FALSE;
    uint32_t ok = uikit_replay_validate(u32_ro(p, n));
    (*env)->ReleaseIntArrayElements(env, buf, p, JNI_ABORT);
    return ok ? JNI_TRUE : JNI_FALSE;
}

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_replayGet(JNIEnv *env, jclass cls, jintArray buf, jint field) {
    (void)cls;
    if (!buf) return 0;
    jsize n = (*env)->GetArrayLength(env, buf);
    jint *p = (*env)->GetIntArrayElements(env, buf, NULL);
    if (!p) return 0;
    uint32_t v = uikit_replay_get(u32_ro(p, n), (uint32_t)field);
    (*env)->ReleaseIntArrayElements(env, buf, p, JNI_ABORT);
    return (jint)v;
}

JNIEXPORT jint JNICALL Java_org_slime_uikit_UiKitNative_replayCompare(JNIEnv *env, jclass cls, jintArray a, jintArray b) {
    (void)cls;
    if (!a || !b) return -1;
    jsize na = (*env)->GetArrayLength(env, a);
    jsize nb = (*env)->GetArrayLength(env, b);
    jint *pa = (*env)->GetIntArrayElements(env, a, NULL);
    jint *pb = (*env)->GetIntArrayElements(env, b, NULL);
    if (!pa || !pb) {
        if (pa) (*env)->ReleaseIntArrayElements(env, a, pa, JNI_ABORT);
        if (pb) (*env)->ReleaseIntArrayElements(env, b, pb, JNI_ABORT);
        return -1;
    }
    uint32_t diff = uikit_replay_compare(u32_ro(pa, na), u32_ro(pb, nb));
    (*env)->ReleaseIntArrayElements(env, a, pa, JNI_ABORT);
    (*env)->ReleaseIntArrayElements(env, b, pb, JNI_ABORT);
    return (jint)diff;
}

JNIEXPORT jboolean JNICALL Java_org_slime_uikit_UiKitNative_replayValidateDirect(JNIEnv *env, jclass cls, jobject buf, jint intLen) {
    (void)cls;
    if (!buf || intLen <= 0) return JNI_FALSE;
    jlong cap = (*env)->GetDirectBufferCapacity(env, buf);
    if (cap < (jlong)intLen * 4LL) return JNI_FALSE;
    const void *ptr = (*env)->GetDirectBufferAddress(env, buf);
    if (!ptr) return JNI_FALSE;
    SlimeSlice_U32 s = { (const uint32_t *)ptr, (size_t)intLen };
    return uikit_replay_validate(s) ? JNI_TRUE : JNI_FALSE;
}
