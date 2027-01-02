/* TDD proof for V04: live C SLMRNG01 rings must emit REC_TAG_META (tag 4)
 * carrying SLIME_TARGET_TRIPLE on open and re-emit it after wrap eviction. */
#define _POSIX_C_SOURCE 200809L
#ifndef SLIME_TARGET_TRIPLE
#define SLIME_TARGET_TRIPLE "aarch64-apple-darwin"
#endif
#include "../slime_runtime_record.c"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static uint64_t r64(const uint8_t *p) {
    uint64_t v = 0;
    for (int i = 0; i < 8; i++) v |= (uint64_t)p[i] << (i * 8);
    return v;
}
static uint32_t r32(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static int find_meta_triple(const uint8_t *base, size_t cap, char *out, size_t out_cap, int *out_events) {
    uint64_t ga = r64(base + 16u), gb = r64(base + 128u + 16u);
    int ok_a = !memcmp(base, "SLMRNG01", 8) && fnv1a64(base, 120u) == r64(base + 120u);
    int ok_b = !memcmp(base + 128u, "SLMRNG01", 8) && fnv1a64(base + 128u, 120u) == r64(base + 128u + 120u);
    assert(ok_a || ok_b);
    const uint8_t *hdr = (ok_b && (!ok_a || gb > ga)) ? (base + 128u) : base;
    uint64_t rp = r64(hdr + 88u), wp = r64(hdr + 32u);
    int found = 0, evs = 0;
    out[0] = '\0';
    while (rp < wp) {
        size_t phys = (size_t)(rp % cap), rem = cap - phys;
        if (rem < 4u) { rp += rem; continue; }
        const uint8_t *rec = base + 256u + phys;
        uint32_t blen = r32(rec);
        if (blen == UINT32_MAX) { rp += rem; continue; }
        assert(rem >= 16u && blen > 0u && 16u + (size_t)blen <= rem);
        uint64_t want = r64(rec + 8u);
        assert(fnv1a64_update(fnv1a64(rec, 8u), rec + 16u, blen) == want);
        uint8_t tag = rec[4];
        if (tag == 4u) {
            assert(rec[5] == 0u);
            assert(blen < out_cap);
            memcpy(out, rec + 16u, blen);
            out[blen] = '\0';
            found = 1;
        } else {
            evs++;
        }
        rp += 16u + blen;
    }
    if (out_events) *out_events = evs;
    return found;
}

static void reset_globals(void) {
    s_rec_mode = 2;
    s_rec_tier = 1;
    s_mm_backp = 1;
    s_ring_bytes = 0u;
    s_sample_every = 1u;
    s_compress_content = 0;
    s_rec_complete = 1;
    s_incomplete_reason[0] = '\0';
}

int main(void) {
    char path[] = "/tmp/v04_ring_meta_XXXXXX";
    int fd = mkstemp(path);
    assert(fd >= 0);
    close(fd);
    reset_globals();
    assert(mm_ring_open(path, 4096u) == 1);

    char meta[512];
    int evs = 0;
    const char *want = "{\"target_triple\":\"" SLIME_TARGET_TRIPLE "\"}";
    assert(find_meta_triple(s_mm_base, 4096u, meta, sizeof(meta), &evs) == 1);
    assert(strcmp(meta, want) == 0 && evs == 0);

    const char *ev = "{\"seq\":1,\"request_id\":\"r1\",\"payload\":{}}";
    mm_ring_append_json(1u, 1u, ev, strlen(ev));
    mm_ring_flush();
    assert(find_meta_triple(s_mm_base, 4096u, meta, sizeof(meta), &evs) == 1);
    assert(strcmp(meta, want) == 0 && evs == 1);
    assert(s_mm_fseq == 1u);

    /* Wrap the 4096-byte ring twice to evict the initial REC_TAG_META record. */
    uint8_t big[2400];
    memset(big, 'Z', sizeof(big));
    mm_ring_write_rec(2u, 1u, 2u, 2u, 1u, big, sizeof(big));
    mm_ring_flush();
    mm_ring_write_rec(2u, 1u, 3u, 3u, 1u, big, sizeof(big));
    mm_ring_flush();
    assert(find_meta_triple(s_mm_base, 4096u, meta, sizeof(meta), &evs) == 1);
    assert(strcmp(meta, want) == 0 && evs == 1);

    mm_ring_close();
    unlink(path);
    printf("V04_RING_TARGET_TRIPLE_PASS\n");
    return 0;
}
