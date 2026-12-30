/* Independent blind adversarial C test for T02 runtime/slime-rt-record.
 * Checks policy parsing parity, oversized SLMRNG01 drop honesty, sampling/counters
 * completeness honesty, wrap crash-consistency, and ASan/LSan/UBSan/TSan cleanliness. */
#define _POSIX_C_SOURCE 200809L
#include "../slime_runtime_record.c"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int fail_count = 0;
#define CHECK(cond, ...) do { \
    if (!(cond)) { fprintf(stderr, "ADV_FAIL: "); fprintf(stderr, __VA_ARGS__); fprintf(stderr, "\n"); fail_count++; } \
} while (0)

static uint64_t read_le64(const uint8_t *p) {
    uint64_t v = 0;
    for (int i = 0; i < 8; i++) v |= ((uint64_t)p[i] << (i * 8));
    return v;
}

static uint16_t read_le16(const uint8_t *p) {
    return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}

static void reset_policy_globals(void) {
    s_rec_mode = 2;
    s_rec_tier = 0;
    s_mm_backp = -1;
    s_ring_bytes = 0u;
    s_sample_every = 1u;
    s_compress_content = 1;
    s_ring_ev_seen = 0u;
    s_frame_budget = SLIME_REC_MAX_BYTES;
    s_event_budget = SIZE_MAX;
    s_retention_enabled = 0;
    s_rec_complete = 1;
    s_incomplete_reason[0] = '\0';
}

int main(void) {
    /* 1. Policy parser parity with Rust policy.rs */
    reset_policy_globals();
    CHECK(parse_policy("[record]\nmode = \"all\"\nbackpressure = \"stop_keep_prefix\"\n") == 1,
          "parse_policy rejected canonical backpressure=\"stop_keep_prefix\"");
    reset_policy_globals();
    CHECK(parse_policy("[record]\nmode = \"all\"\ntier = \"flight-history\"\n") == 1,
          "parse_policy rejected canonical tier=\"flight-history\"");
    reset_policy_globals();
    CHECK(parse_policy("[record]\nmode = \"all\"\nbackpressure = \"overwrite\"\n") == 1,
          "parse_policy rejected alias backpressure=\"overwrite\"");
    reset_policy_globals();
    CHECK(parse_policy("[record]\nmode = \"all\"\nbackpressure = \"sample\"\n") == 0,
          "parse_policy accepted backpressure=\"sample\" without sample_every");
    reset_policy_globals();
    CHECK(parse_policy("[record]\nmode = \"all\"\nsample_every = 4\n") == 0,
          "parse_policy accepted sample_every without backpressure=\"sample\"");

    /* 2. Oversized single record (> s_mm_cap) must clear RING_FLAG_COMPLETE and mark dirty */
    char path[] = "/tmp/t02_adv_ovr_XXXXXX";
    int fd = mkstemp(path);
    assert(fd >= 0);
    close(fd);
    reset_policy_globals();
    s_rec_tier = 1;
    s_compress_content = 0;
    CHECK(mm_ring_open(path, 4096u) == 1, "mm_ring_open failed");
    size_t big_len = 8192u;
    uint8_t *big = (uint8_t *)malloc(big_len);
    assert(big != NULL);
    memset(big, 'A', big_len);
    mm_ring_write_rec(2u, 1u, 1u, 1u, 1u, big, big_len);
    mm_ring_flush();
    uint16_t flags = read_le16(s_mm_base + 10u);
    uint64_t drop_ev = read_le64(s_mm_base + 56u);
    uint16_t flags_b = read_le16(s_mm_base + 128u + 10u);
    uint64_t gen_a = read_le64(s_mm_base + 16u);
    uint64_t gen_b = read_le64(s_mm_base + 128u + 16u);
    int newest_b = (fnv1a64(s_mm_base + 128u, 120u) == read_le64(s_mm_base + 128u + 120u)) && gen_b > gen_a;
    uint16_t eff_flags = newest_b ? flags_b : flags;
    uint64_t eff_drop = newest_b ? read_le64(s_mm_base + 128u + 56u) : drop_ev;
    CHECK((eff_flags & 2u) == 0u,
          "oversized drop left RING_FLAG_COMPLETE=1 in header (flags=0x%x drop_ev=%llu)",
          (unsigned)eff_flags, (unsigned long long)eff_drop);
    CHECK(eff_drop > 0u,
          "oversized drop left header dropped_events=0 (s_mm_dirty not set)");
    free(big);
    mm_ring_close();
    unlink(path);

    /* 3. Wrap-around header/data ordering: simulate SIGKILL right after mm_ring_write_rec before mm_ring_flush */
    char wpath[] = "/tmp/t02_adv_wrap_XXXXXX";
    fd = mkstemp(wpath);
    assert(fd >= 0);
    close(fd);
    reset_policy_globals();
    s_rec_tier = 1;
    s_compress_content = 0;
    CHECK(mm_ring_open(wpath, 4096u) == 1, "mm_ring_open wrap failed");
    uint8_t payload[1800];
    memset(payload, 'B', sizeof(payload));
    mm_ring_write_rec(2u, 1u, 1u, 1u, 1u, payload, sizeof(payload));
    mm_ring_flush();
    mm_ring_write_rec(2u, 1u, 2u, 2u, 1u, payload, sizeof(payload));
    mm_ring_flush();
    /* Record 3 wraps and overwrites record 1 BEFORE header read_pos is bumped */
    uint8_t p3[1800];
    memset(p3, 'C', sizeof(p3));
    mm_ring_write_rec(2u, 1u, 3u, 3u, 1u, p3, sizeof(p3));
    /* Inspect active header read_pos vs record 1 bytes right now (simulating SIGKILL pre-flush) */
    uint64_t ga = read_le64(s_mm_base + 16u), gb = read_le64(s_mm_base + 128u + 16u);
    const uint8_t *hdr = (gb > ga) ? (s_mm_base + 128u) : s_mm_base;
    uint64_t rpos = read_le64(hdr + 88u);
    uint64_t wpos = read_le64(hdr + 32u);
    const uint8_t *rec1 = s_mm_base + 256u + (rpos % 4096u);
    uint32_t r1_len = (uint32_t)rec1[0] | ((uint32_t)rec1[1] << 8) | ((uint32_t)rec1[2] << 16) | ((uint32_t)rec1[3] << 24);
    uint64_t want_csum = read_le64(rec1 + 8u);
    int r1_valid = (r1_len > 0u && 16u + r1_len <= 4096u &&
                    fnv1a64_update(fnv1a64(rec1, 8u), rec1 + 16u, r1_len) == want_csum &&
                    rec1[16] == 'B');
    CHECK(r1_valid,
          "wrap overwrote active header read_pos=%llu (write_pos=%llu, byte0='%c' expected 'B') before committing new header — SIGKILL silently replaces record 1 with record 3!",
          (unsigned long long)rpos, (unsigned long long)wpos, (char)rec1[16]);
    mm_ring_close();
    unlink(wpath);

    /* 4. Sanitizer sweep: batching, compression, wrapping, SLMCMP01 round-trip */
    char spath[] = "/tmp/t02_adv_san_XXXXXX";
    fd = mkstemp(spath);
    assert(fd >= 0);
    close(fd);
    reset_policy_globals();
    s_rec_tier = 1;
    s_compress_content = 1;
    CHECK(mm_ring_open(spath, 8192u) == 1, "mm_ring_open san failed");
    const char *msg = "{\"msg\":\"repeated_repeated_repeated_repeated_repeated_repeated_repeated\"}";
    for (uint64_t i = 1; i <= 200; i++) {
        mm_ring_append_json(1u, i, msg, strlen(msg));
        if ((i % 17u) == 0u) mm_ring_flush();
    }
    mm_ring_flush();
    mm_ring_close();
    unlink(spath);

    /* 5. Round 2 wrap edge: single large record evicted with wskip > 0 (s_mm_meta_n == 0) */
    char epath[] = "/tmp/t02_adv_edge_XXXXXX";
    fd = mkstemp(epath);
    assert(fd >= 0);
    close(fd);
    reset_policy_globals();
    s_rec_tier = 1;
    s_mm_backp = 1;
    s_compress_content = 0;
    CHECK(mm_ring_open(epath, 4096u) == 1, "mm_ring_open edge failed");
    uint8_t big3k[3000];
    memset(big3k, 'D', sizeof(big3k));
    mm_ring_write_rec(2u, 1u, 1u, 1u, 1u, big3k, sizeof(big3k));
    mm_ring_flush();
    mm_ring_write_rec(2u, 1u, 2u, 2u, 1u, big3k, sizeof(big3k));
    mm_ring_flush();
    uint64_t ega = read_le64(s_mm_base + 16u), egb = read_le64(s_mm_base + 128u + 16u);
    CHECK(ega >= 2u || egb >= 2u, "expected gen >= 2 after wrap");
    /* Verify the intermediate evicted header (gen - 1) did not commit read_pos > write_pos */
    uint64_t prev_off = (ega > egb) ? 128u : 0u;
    uint64_t prev_wp = read_le64(s_mm_base + prev_off + 32u);
    uint64_t prev_rp = read_le64(s_mm_base + prev_off + 88u);
    CHECK(prev_rp <= prev_wp,
          "two-phase wrap committed invalid header slot (read_pos=%llu > write_pos=%llu) when s_mm_meta_n==0 and wskip>0!",
          (unsigned long long)prev_rp, (unsigned long long)prev_wp);
    mm_ring_close();
    unlink(epath);

    /* 6. Round 2 stop_keep_prefix latch + batch event count drop */
    char lpath[] = "/tmp/t02_adv_latch_XXXXXX";
    fd = mkstemp(lpath);
    assert(fd >= 0);
    close(fd);
    reset_policy_globals();
    s_rec_tier = 0;
    s_mm_backp = 0;
    s_compress_content = 0;
    CHECK(mm_ring_open(lpath, 4096u) == 1, "mm_ring_open latch failed");
    uint8_t batch3[300];
    memset(batch3, 'E', sizeof(batch3));
    mm_ring_write_rec(3u, 0u, 10u, 12u, 3u, big3k, sizeof(big3k)); /* fits: 3016 B */
    mm_ring_write_rec(3u, 0u, 13u, 15u, 3u, big3k, sizeof(big3k)); /* overflows -> latches stop, drops 3 */
    mm_ring_write_rec(2u, 1u, 16u, 16u, 1u, batch3, sizeof(batch3)); /* smaller -> MUST still drop */
    mm_ring_flush();
    uint64_t la = read_le64(s_mm_base + 16u), lb = read_le64(s_mm_base + 128u + 16u);
    const uint8_t *lhdr = (lb > la) ? (s_mm_base + 128u) : s_mm_base;
    CHECK((read_le16(lhdr + 10u) & 2u) == 0u, "stop_keep_prefix left COMPLETE=1");
    CHECK(read_le64(lhdr + 56u) == 4u, "expected dropped_events=4 (3+1), got %llu", (unsigned long long)read_le64(lhdr + 56u));
    CHECK(read_le64(lhdr + 96u) == 13u && read_le64(lhdr + 80u) == 16u,
          "expected uncov 13..=16, got %llu..=%llu", (unsigned long long)read_le64(lhdr + 96u), (unsigned long long)read_le64(lhdr + 80u));
    mm_ring_close();
    unlink(lpath);

    if (fail_count > 0) {
        fprintf(stderr, "TOTAL_ADV_FAILURES=%d\n", fail_count);
        return 1;
    }
    printf("T02_ADV_C_ALL_PASS\n");
    return 0;
}
