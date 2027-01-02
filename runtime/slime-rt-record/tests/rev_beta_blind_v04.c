/* Independent blind adversarial test for V04 SLMRNG01 REC_TAG_META provenance. */
#define SLIME_TARGET_TRIPLE "x86_64\"evil-linux-gnu"
#include "../slime_runtime_record.c"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static uint64_t rd64(const uint8_t *p) { return rd_u64_le(p); }

static int scan_meta_triples(const uint8_t *base, size_t cap, char *last_out, size_t out_sz, uint64_t *first_seq_out, int *meta_count_out) {
    const uint8_t *a = base, *c = base + 128u;
    int ok_a = !memcmp(a, "SLMRNG01", 8) && fnv1a64(a, 120u) == rd64(a + 120u);
    int ok_c = !memcmp(c, "SLMRNG01", 8) && fnv1a64(c, 120u) == rd64(c + 120u);
    assert(ok_a || ok_c);
    const uint8_t *h = (ok_c && (!ok_a || rd64(c + 16u) > rd64(a + 16u))) ? c : a;
    uint64_t rp = rd64(h + 88u), wp = rd64(h + 32u);
    *first_seq_out = rd64(h + 40u);
    int metas = 0;
    uint64_t pos = rp;
    while (pos + 16u <= wp) {
        size_t phys = (size_t)(pos % cap);
        if (phys + 4u > cap) { pos += cap - phys; continue; }
        uint32_t blen = rd_u32_le(base + 256u + phys);
        if (blen == UINT32_MAX) { pos += cap - phys; continue; }
        if (blen == 0u || phys + 16u + blen > cap || pos + 16u + blen > wp) break;
        uint32_t rlen = 16u + blen;
        const uint8_t *rh = base + 256u + phys;
        uint8_t tag = rh[4], flags = rh[5];
        if (tag == 4u) {
            assert((flags & 1u) == 0u); /* metadata must never be LZ-compressed */
            uint64_t want = rd64(rh + 8u);
            uint64_t got = fnv1a64_update(fnv1a64(rh, 8u), rh + 16u, blen);
            assert(got == want);
            assert((size_t)blen < out_sz);
            memcpy(last_out, rh + 16u, blen);
            last_out[blen] = '\0';
            metas++;
        }
        pos += rlen;
    }
    *meta_count_out = metas;
    return metas > 0;
}

int main(void) {
    char path[] = "/tmp/rev_beta_v04_XXXXXX";
    int fd = mkstemp(path);
    assert(fd >= 0);
    close(fd);

    /* Case 1: zero-event ring still carries escaped REC_TAG_META immediately. */
    assert(mm_ring_open(path, 4096u) == 1);
    char meta[512];
    uint64_t fseq = 999;
    int metas = 0;
    assert(scan_meta_triples(s_mm_base, 4096u, meta, sizeof(meta), &fseq, &metas) == 1);
    assert(metas == 1);
    assert(strcmp(meta, "{\"target_triple\":\"x86_64\\\"evil-linux-gnu\"}") == 0);
    assert(fseq == 0u);

    /* Case 2: force overwrite-mode wrap-around using incompressible bytes so initial metadata is evicted. */
    s_mm_backp = 1;
    uint8_t big[900];
    uint64_t rng = 0x9e3779b97f4a7c15ULL;
    for (uint64_t i = 1; i <= 10u; i++) {
        for (size_t k = 0; k < sizeof(big); k++) {
            rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17;
            big[k] = (uint8_t)(rng & 0xffu);
        }
        mm_ring_write_rec(2u, 1u, i, i, 1u, big, sizeof(big));
    }
    assert(s_mm_has_meta == 0); /* initial metadata evicted by wrap */
    mm_ring_flush();
    assert(s_mm_has_meta == 1); /* flush re-emitted metadata */

    metas = 0;
    fseq = 0;
    assert(scan_meta_triples(s_mm_base, 4096u, meta, sizeof(meta), &fseq, &metas) == 1);
    assert(strcmp(meta, "{\"target_triple\":\"x86_64\\\"evil-linux-gnu\"}") == 0);
    assert(fseq > 0u); /* mm_first_fseq must skip trailing tag=4 fseq=0 record */

    mm_ring_close();
    unlink(path);
    puts("REV_BETA_BLIND_V04_OK");
    return 0;
}
