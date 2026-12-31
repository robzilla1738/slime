/* Unit tests for C REC_TAG_BATCH=1 encoder edge cases (mm_encode_batch_v1). */
#define _POSIX_C_SOURCE 200809L
#include "../slime_runtime_record.c"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void append_ent(json_buf *jb, uint16_t kind, uint64_t seq, const char *js) {
    uint8_t hdr[14];
    size_t n = strlen(js);
    put_u16_le(hdr, kind);
    put_u64_le(hdr + 2, seq);
    put_u32_le(hdr + 10, (uint32_t)n);
    json_bytes(jb, (const char *)hdr, 14u);
    json_bytes(jb, js, n);
}

int main(void) {
    json_buf jb = {0};
    /* Event 1: empty request_id (exercises NULL-safe len==0 intern), empty obj {},
     * negative int, 0, uint, float, UTF-16 surrogate pair, handle, span, callers. */
    append_ent(&jb, 4u, 1u,
        "{\"callers\":[\"a\",\"b\"],\"handle\":{\"gen\":1,\"packed\":4294967298,\"slot\":2},"
        "\"kind\":4,\"kind_name\":\"RequestStart\",\"monotonic_ns\":1000,"
        "\"payload\":{\"empty\":{},\"z\":0,\"u\":42,\"n\":-7,\"f\":1.5,\"s\":\"hi\\uD83D\\uDE00\\n\"},"
        "\"request_id\":\"\",\"seq\":1,"
        "\"span\":{\"line\":12,\"col\":3,\"file\":\"a.slime\",\"func\":\"main\"},\"task_id\":0}");
    /* Event 2: repeats dict/schema/request_id/span, exercises delta num & seq step 1. */
    append_ent(&jb, 8u, 2u,
        "{\"callers\":[],\"handle\":{\"gen\":1,\"packed\":4294967298,\"slot\":2},"
        "\"kind\":8,\"kind_name\":\"ResponseSent\",\"monotonic_ns\":1500,"
        "\"payload\":{\"empty\":{},\"z\":0,\"u\":45,\"n\":-10,\"f\":2.5,\"s\":\"ok\"},"
        "\"request_id\":\"\",\"seq\":2,"
        "\"span\":{\"line\":12,\"col\":3,\"file\":\"a.slime\",\"func\":\"main\"},\"task_id\":0}");
    assert(mm_encode_batch_v1((const uint8_t *)jb.data, jb.len, 900u) == 1);
    assert(s_mm_cb.out.len > 0u && s_mm_cb.dn >= 2u && s_mm_cb.sn >= 2u);
    /* Verify malformed JSON cleanly returns 0 (triggers tag=3 fallback). */
    jb.len = 0u;
    append_ent(&jb, 4u, 1u, "{\"kind\":4,\"payload\":");
    assert(mm_encode_batch_v1((const uint8_t *)jb.data, jb.len, 0u) == 0);
    /* Verify invalid lone surrogate cleanly returns 0. */
    jb.len = 0u;
    append_ent(&jb, 4u, 1u, "{\"kind\":4,\"payload\":{\"s\":\"\\uD800\"}}");
    assert(mm_encode_batch_v1((const uint8_t *)jb.data, jb.len, 0u) == 0);
    /* Verify handle gen=0 cleanly returns 0. */
    jb.len = 0u;
    append_ent(&jb, 4u, 1u, "{\"handle\":{\"gen\":0,\"packed\":1,\"slot\":1},\"kind\":4,\"payload\":{}}");
    assert(mm_encode_batch_v1((const uint8_t *)jb.data, jb.len, 0u) == 0);
    /* Verify span missing file cleanly returns 0 (no uninit fbuf read). */
    jb.len = 0u;
    append_ent(&jb, 4u, 1u, "{\"kind\":4,\"payload\":{},\"span\":{\"line\":1,\"col\":1,\"func\":\"f\"}}");
    assert(mm_encode_batch_v1((const uint8_t *)jb.data, jb.len, 0u) == 0);
    /* Verify span with empty file & func encodes without NULL memchr UB. */
    jb.len = 0u;
    append_ent(&jb, 4u, 1u, "{\"kind\":4,\"payload\":{},\"span\":{\"line\":0,\"col\":0,\"file\":\"\",\"func\":\"\"}}");
    assert(mm_encode_batch_v1((const uint8_t *)jb.data, jb.len, 0u) == 1);
    /* Verify trailing garbage and NUL-in-key cleanly fall back (return 0). */
    const char *bad[] = {
        "{\"kind\":4,\"payload\":nulljunk}",
        "{\"kind\":4,\"payload\":{\"k\":truejunk}}",
        "{\"kind\":4,\"payload\":{}}junk",
        "{\"kind\":4,\"payload\\u0000x\":{}}",
    };
    for (size_t i = 0u; i < sizeof(bad) / sizeof(bad[0]); i++) {
        jb.len = 0u; append_ent(&jb, 4u, 1u, bad[i]);
        assert(mm_encode_batch_v1((const uint8_t *)jb.data, jb.len, 0u) == 0);
    }
    free(jb.data);
    mm_cb_free();
    printf("t02_compact_batch_test: ALL PASS\n");
    return 0;
}
