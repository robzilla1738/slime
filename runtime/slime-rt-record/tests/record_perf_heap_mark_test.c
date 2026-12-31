/* Regression and adversarial tests for generation-tracked heap marks,
 * coalesced REC_OP_FREE_GEN with deferred libc free(), zero-copy TLS slab
 * swaps, and multi-session resets in runtime/slime-rt-record. */
#define _POSIX_C_SOURCE 200809L
#include "../slime_runtime_record.c"
#include <assert.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int fail_count = 0;
#define CHECK(cond, ...) do { \
    if (!(cond)) { \
        fprintf(stderr, "REC_PERF_FAIL(%d): ", __LINE__); \
        fprintf(stderr, __VA_ARGS__); \
        fprintf(stderr, "\n"); \
        fail_count++; \
    } \
} while (0)

static const char *k_req_get = "GET /x HTTP/1.1\r\nHost: t\r\nContent-Length: 0\r\n\r\n";
static const char *k_resp_ok = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";

static void start_session(const char *out_path) {
    char *argv[] = {"rec_perf_test", NULL};
    unsetenv("SLIME_RECORD_POLICY");
    setenv("SLIME_RECORD_OUT", out_path, 1);
    slime_runtime_record_init(1, argv);
}

static size_t count_slabs(const rec_slab_t *s) {
    size_t n = 0u;
    while (s) { n++; s = s->next; }
    return n;
}

static void check_slab_accounting(const char *label) {
    pthread_mutex_lock(&s_q_mu);
    size_t total = count_slabs(s_q_free) + count_slabs(s_q_head) + (s_q_cur ? 1u : 0u);
    CHECK(total == s_q_alloc_slabs, "%s: slab mismatch total=%zu alloc=%zu", label, total, s_q_alloc_slabs);
    CHECK(s_q_alloc_slabs <= s_q_max_slabs, "%s: slab cap exceeded alloc=%zu max=%zu", label, s_q_alloc_slabs, s_q_max_slabs);
    pthread_mutex_unlock(&s_q_mu);
}

static void check_heap_clean(const char *label, uint64_t want_live, size_t want_gen) {
    pthread_mutex_lock(&s_heap_mu);
    CHECK(!s_heap_invalid, "%s: heap became invalid", label);
    CHECK(s_heap_live == want_live, "%s: live=%llu want=%llu",
          label, (unsigned long long)s_heap_live, (unsigned long long)want_live);
    CHECK(s_gen_len == want_gen, "%s: gen_len=%zu want=%zu", label, s_gen_len, want_gen);
    pthread_mutex_unlock(&s_heap_mu);
}

static void test_overlapping_windows_and_peak(void) {
    char path[] = "/tmp/rp_hm_ov_XXXXXX";
    int fd = mkstemp(path); assert(fd >= 0); close(fd);
    start_session(path);

    /* Overlapping HTTP windows: req1 allocs p1 (4096) -> net_read -> req2 starts
     * -> p1 freed (FREE_GEN deferred) -> req1 new_live drops to 0, req2 untouched. */
    slime_runtime_record_net_accept(1u);
    slime_runtime_record_net_read(1u, (const uint8_t *)k_req_get, strlen(k_req_get));
    void *p1 = malloc(4096u); assert(p1);
    slime_runtime_record_alloc(p1, 4096u);
    slime_runtime_record_net_accept(2u);
    slime_runtime_record_net_read(2u, (const uint8_t *)k_req_get, strlen(k_req_get));
    rec_drain_encoder();

    pthread_mutex_lock(&s_heap_mu);
    CHECK(s_window_count == 2u, "expected 2 active windows, got %zu", s_window_count);
    CHECK(s_heap_live == 4096u, "expected live 4096 after p1 mark, got %llu", (unsigned long long)s_heap_live);
    CHECK(s_gen_len == 0u, "expected gen_len 0 after drain pinned p1, got %zu", s_gen_len);
    pthread_mutex_unlock(&s_heap_mu);

    /* Free p1 via gen-tracked path: alloc p0 (1000) -> net_read -> p1_b (2000) -> free(p0). */
    slime_runtime_record_free_release(p1);
    rec_drain_encoder();
    check_heap_clean("after p1 free", 0u, 0u);

    /* Fresh overlapping test strictly via HEAP_MARK + FREE_GEN without draining in between. */
    void *a = malloc(4096u); assert(a);
    slime_runtime_record_alloc(a, 4096u);
    slime_runtime_record_net_read(1u, (const uint8_t *)"x", 1u);
    /* Re-read on conn 2 leaves req1 open, opens no new req (already open),
     * then free(a) emits FREE_GEN and defers free(a) in free_q. */
    CHECK(s_tls_ptr && s_tls_ptr->live_n == 1u, "a should remain in TLS live[] across net_read");
    slime_runtime_record_free_release(a);
    CHECK(s_tls_ptr && s_tls_ptr->free_n == 1u, "FREE_GEN must defer libc free() in free_q[]");
    CHECK(s_tls_ptr && s_tls_ptr->free_q[0] == a, "free_q[0] must hold deferred pointer a");
    rec_drain_encoder();
    check_heap_clean("after a FREE_GEN", 0u, 0u);
    CHECK(s_tls_ptr && s_tls_ptr->free_n == 0u, "drain must release deferred free_q[]");

    /* Verify overlapping window new_live updates directly on s_gen_map birth epochs. */
    slime_runtime_record_net_write(1u, (const uint8_t *)k_resp_ok, strlen(k_resp_ok));
    slime_runtime_record_net_write(2u, (const uint8_t *)k_resp_ok, strlen(k_resp_ok));
    rec_drain_encoder();

    /* Peak ordering: p0 (1000, gen 0) -> net_read -> p2 (2000, gen 1) -> free(p0).
     * Peak over entry MUST be 3000, NOT max(1000, 2000) == 2000. */
    slime_runtime_record_net_accept(3u);
    slime_runtime_record_net_read(3u, (const uint8_t *)k_req_get, strlen(k_req_get));
    rec_drain_encoder();
    void *p0 = malloc(1000u); assert(p0);
    void *p2 = malloc(2000u); assert(p2);
    slime_runtime_record_alloc(p0, 1000u);
    slime_runtime_record_net_read(3u, (const uint8_t *)"y", 1u);
    slime_runtime_record_alloc(p2, 2000u);
    slime_runtime_record_free_release(p0);
    CHECK(s_tls_ptr && s_tls_ptr->free_n == 1u && s_tls_ptr->free_q[0] == p0,
          "p0 FREE_GEN must defer libc free()");
    rec_drain_encoder();

    pthread_mutex_lock(&s_heap_mu);
    CHECK(!s_heap_invalid, "peak test invalidated heap");
    CHECK(s_window_count == 1u, "peak test window count=%zu", s_window_count);
    CHECK(s_heap_live == 2000u, "peak test live=%llu want 2000", (unsigned long long)s_heap_live);
    CHECK(s_win_state[0].peak == 3000u, "peak test peak=%llu want 3000", (unsigned long long)s_win_state[0].peak);
    CHECK(s_win_state[0].new_peak == 3000u, "peak test new_peak=%llu want 3000", (unsigned long long)s_win_state[0].new_peak);
    CHECK(s_win_state[0].new_live == 2000u, "peak test new_live=%llu want 2000", (unsigned long long)s_win_state[0].new_live);
    pthread_mutex_unlock(&s_heap_mu);

    slime_runtime_record_free_release(p2);
    slime_runtime_record_net_write(3u, (const uint8_t *)k_resp_ok, strlen(k_resp_ok));
    rec_drain_encoder();
    check_heap_clean("after peak test cleanup", 0u, 0u);

    /* Overlapping birth_epoch filtering on enc_free_gen: req4 sees p4 born before
     * req5 starts; freeing p4 drops req4 new_live to 0 and leaves req5 new_live 0. */
    slime_runtime_record_net_accept(4u);
    slime_runtime_record_net_read(4u, (const uint8_t *)k_req_get, strlen(k_req_get));
    rec_drain_encoder();
    rec_heap_mark_t mk = {.peak = 512u, .live = 512u, .allocs = 1u, .bytes_lo = 512u, .cnt = 1u};
    pthread_mutex_lock(&s_heap_mu);
    enc_heap_mark(9999u, 1u, &mk);
    pthread_mutex_unlock(&s_heap_mu);
    slime_runtime_record_net_accept(5u);
    slime_runtime_record_net_read(5u, (const uint8_t *)k_req_get, strlen(k_req_get));
    rec_drain_encoder();
    pthread_mutex_lock(&s_heap_mu);
    rec_free_gen_t fg = {.bytes = 512u, .cnt = 1u};
    enc_free_gen(9999u, 1u, &fg);
    CHECK(s_window_count == 2u, "overlap filter expected 2 windows, got %zu", s_window_count);
    for (size_t i = 0u; i < s_window_count; i++) {
        CHECK(s_win_state[i].new_live == 0u, "overlap filter window[%zu] new_live=%llu want 0",
              i, (unsigned long long)s_win_state[i].new_live);
    }
    CHECK(s_heap_live == 0u && s_gen_len == 0u && !s_heap_invalid, "overlap filter dirty state");
    pthread_mutex_unlock(&s_heap_mu);

    on_exit_flush();
    CHECK(s_gen_map == NULL && s_gen_len == 0u && s_gen_cap == 0u, "on_exit_flush did not clear s_gen_map");
    unlink(path);
}

static void test_zero_byte_coalesce_overflow_and_oom(void) {
    char path[] = "/tmp/rp_hm_co_XXXXXX";
    int fd = mkstemp(path); assert(fd >= 0); close(fd);
    start_session(path);

    /* Zero-byte allocation across HEAP_MARK -> FREE_GEN. */
    void *z = malloc(1u); assert(z);
    slime_runtime_record_alloc(z, 0u);
    slime_runtime_record_net_read(1u, (const uint8_t *)"z", 1u);
    CHECK(s_tls_ptr && s_tls_ptr->live_n == 1u, "zero-byte alloc missing from TLS live[]");
    slime_runtime_record_free_release(z);
    rec_drain_encoder();
    check_heap_clean("zero-byte HEAP_MARK->FREE_GEN", 0u, 0u);

    /* 20 consecutive old-gen frees coalesce into 1 REC_OP_FREE_GEN, then
     * REC_OP_NET_ACCEPT breaks coalescing cleanly. */
    void *ptrs[21];
    for (int i = 0; i < 21; i++) {
        ptrs[i] = malloc((size_t)(16 + i)); assert(ptrs[i]);
        slime_runtime_record_alloc(ptrs[i], (uint64_t)(16 + i));
    }
    slime_runtime_record_net_read(1u, (const uint8_t *)"m", 1u);
    size_t before = s_tls_ptr->raw_used;
    for (int i = 0; i < 20; i++) slime_runtime_record_free_release(ptrs[i]);
    size_t after_20 = s_tls_ptr->raw_used;
    CHECK(after_20 - before == sizeof(rec_ev_hdr_t) + sizeof(rec_free_gen_t),
          "expected 1 coalesced FREE_GEN (%zu B), got %zu B",
          sizeof(rec_ev_hdr_t) + sizeof(rec_free_gen_t), after_20 - before);
    CHECK(s_tls_ptr->last_fg_off == before, "last_fg_off mismatch");
    CHECK(s_tls_ptr->last_fg_cnt == 20u, "cached coalesced cnt=%llu want 20", (unsigned long long)s_tls_ptr->last_fg_cnt);

    slime_runtime_record_net_accept(99u);
    CHECK(s_tls_ptr->last_fg_off == SIZE_MAX, "NET_ACCEPT did not break FREE_GEN coalescing");
    rec_free_gen_t fg;
    memcpy(&fg, s_tls_ptr->raw->data + before + sizeof(rec_ev_hdr_t), sizeof(fg));
    CHECK(fg.cnt == 20u, "flushed coalesced cnt=%llu want 20", (unsigned long long)fg.cnt);
    size_t after_accept = s_tls_ptr->raw_used;
    slime_runtime_record_free_release(ptrs[20]);
    CHECK(s_tls_ptr->raw_used - after_accept == sizeof(rec_ev_hdr_t) + sizeof(rec_free_gen_t),
          "post-accept FREE_GEN should emit a new record");
    rec_drain_encoder();
    check_heap_clean("coalesce + break", 0u, 0u);

    /* > REC_TLS_FREE_CAP deferred FREE_GEN frees auto-flush cleanly. */
    unsigned rem = REC_TLS_FREE_CAP + 44u;
    while (rem > 0u) {
        unsigned batch_n = rem > 120u ? 120u : rem;
        void *batch[120];
        for (unsigned i = 0u; i < batch_n; i++) {
            batch[i] = malloc(32u); assert(batch[i]);
            slime_runtime_record_alloc(batch[i], 32u);
        }
        slime_runtime_record_net_read(1u, (const uint8_t *)"b", 1u);
        for (unsigned i = 0u; i < batch_n; i++) slime_runtime_record_free_release(batch[i]);
        rem -= batch_n;
    }
    CHECK(s_tls_ptr->free_n == 44u, "expected 44 remaining in free_q after overflow, got %u", s_tls_ptr->free_n);
    rec_drain_encoder();
    check_heap_clean("free_q overflow", 0u, 0u);

    /* OOM-safe t->raw == NULL path on REC_OP_NET_READ forces flush_heap = 1. */
    void *o = malloc(128u); assert(o);
    slime_runtime_record_alloc(o, 128u);
    rec_slab_t *saved_raw = s_tls_ptr->raw;
    s_tls_ptr->raw = NULL;
    s_tls_ptr->raw_used = 0u;
    rec_enqueue(REC_OP_NET_READ, 0u, 0u, 1u, 1u, NULL, "o", 1u, NULL, 0u);
    rec_drain_encoder();
    if (s_tls_ptr->raw) free(s_tls_ptr->raw);
    s_tls_ptr->raw = saved_raw;
    s_tls_ptr->raw_used = 0u;
    check_heap_clean("t->raw NULL net_read", 128u, 0u);
    slime_runtime_record_free_release(o);
    rec_drain_encoder();
    check_heap_clean("t->raw NULL cleanup", 0u, 0u);

    on_exit_flush();
    unlink(path);
}

typedef struct { int id; } thr_arg_t;
static void *slab_swap_worker(void *arg) {
    thr_arg_t *ta = (thr_arg_t *)arg;
    uint8_t payload[4096];
    memset(payload, 'A' + (ta->id & 15), sizeof(payload));
    for (int i = 0; i < 40; i++) {
        void *p = malloc(64u); assert(p);
        slime_runtime_record_alloc(p, 64u);
        slime_runtime_record_net_read((uint64_t)(10 + ta->id), payload, sizeof(payload));
        slime_runtime_record_free_release(p);
    }
    slime_runtime_record_tls_flush();
    return NULL;
}

static void run_slab_swap_case(size_t max_slabs, const char *label) {
    char path[] = "/tmp/rp_hm_sw_XXXXXX";
    int fd = mkstemp(path); assert(fd >= 0); close(fd);
    start_session(path);
    pthread_mutex_lock(&s_q_mu);
    s_q_max_slabs = max_slabs;
    pthread_mutex_unlock(&s_q_mu);

    pthread_t th[4];
    thr_arg_t args[4];
    for (int i = 0; i < 4; i++) {
        args[i].id = i;
        assert(pthread_create(&th[i], NULL, slab_swap_worker, &args[i]) == 0);
    }
    for (int i = 0; i < 4; i++) assert(pthread_join(th[i], NULL) == 0);
    rec_drain_encoder();
    check_slab_accounting(label);
    check_heap_clean(label, 0u, 0u);
    on_exit_flush();
    unlink(path);
}

static void test_multi_session_reset(void) {
    char p1[] = "/tmp/rp_hm_s1_XXXXXX";
    char p2[] = "/tmp/rp_hm_s2_XXXXXX";
    int fd1 = mkstemp(p1); assert(fd1 >= 0); close(fd1);
    int fd2 = mkstemp(p2); assert(fd2 >= 0); close(fd2);

    start_session(p1);
    void *a = malloc(256u); assert(a);
    slime_runtime_record_alloc(a, 256u);
    slime_runtime_record_net_read(1u, (const uint8_t *)"1", 1u);
    slime_runtime_record_free_release(a);
    /* Intentionally flush via on_exit_flush without draining first. */
    on_exit_flush();
    CHECK(s_gen_map == NULL && s_gen_len == 0u && s_gen_cap == 0u, "session 1 s_gen_map leaked");

    start_session(p2);
    /* Same surviving thread re-enters session 2 cleanly. */
    void *b = malloc(512u); assert(b);
    slime_runtime_record_alloc(b, 512u);
    CHECK(s_tls_ptr && s_tls_ptr->last_fg_off == SIZE_MAX, "session 2 kept stale last_fg_off");
    slime_runtime_record_net_read(1u, (const uint8_t *)"2", 1u);
    slime_runtime_record_free_release(b);
    rec_drain_encoder();
    check_heap_clean("session 2", 0u, 0u);
    on_exit_flush();
    CHECK(s_gen_map == NULL && s_gen_len == 0u && s_gen_cap == 0u, "session 2 s_gen_map leaked");
    unlink(p1);
    unlink(p2);
}

static void test_free_commits_before_return(void) {
    char path[] = "/tmp/rp_hm_fv_XXXXXX";
    int fd = mkstemp(path); assert(fd >= 0); close(fd);
    start_session(path);
    void *p = malloc(4096u); assert(p);
    slime_runtime_record_alloc(p, 4096u);
    /* Two 40 KiB NET_READs overflow t->raw without force_flush, committing HEAP_MARK
     * while leaving p in TLS live[]. */
    uint8_t mid[40000]; memset(mid, 'x', sizeof(mid));
    slime_runtime_record_net_read(1u, mid, sizeof(mid));
    slime_runtime_record_net_read(1u, mid, sizeof(mid));
    CHECK(s_tls_ptr && s_tls_ptr->live_n == 1u, "expected p still in TLS live[]");
    slime_runtime_record_free(p);
    CHECK(s_tls_ptr && s_tls_ptr->raw_used == 0u, "slime_runtime_record_free must flush FREE_GEN before return");
    free(p);
    rec_drain_encoder();
    check_heap_clean("free commits before return", 0u, 0u);
    on_exit_flush();
    unlink(path);
}

static void test_append_live_frames_oversized_ordering(void) {
    char path[] = "/tmp/rp_hm_live_XXXXXX";
    int fd = mkstemp(path); assert(fd >= 0);
    size_t big_len = REC_LIVE_BUF_BYTES + 1024u;
    char *big = (char *)malloc(big_len + 1u); assert(big);
    memset(big, 'B', big_len); big[big_len] = '\0';
    rec_frame_t saved_arr[3] = {
        {.len = 9u, .seq = 1u, .kind = 1u, .json = "{\"a\":1}\n "},
        {.len = big_len, .seq = 2u, .kind = 2u, .json = big},
        {.len = 9u, .seq = 3u, .kind = 3u, .json = "{\"c\":3}\n "},
    };
    rec_frame_t *old_frames = s_frames;
    size_t old_len = s_frames_len, old_written = s_live_frames_written;
    int old_fd = s_live_fd;
    s_frames = saved_arr; s_frames_len = 3u; s_live_frames_written = 0u; s_live_fd = fd;
    append_live_frames_enc();
    CHECK(s_live_frames_written == 3u && s_live_fd == fd, "expected all 3 live frames written");
    s_frames = old_frames; s_frames_len = old_len; s_live_frames_written = old_written; s_live_fd = old_fd;
    CHECK(lseek(fd, 0, SEEK_SET) == 0, "seek live file");
    for (uint64_t want_seq = 1u; want_seq <= 3u; want_seq++) {
        uint8_t fhdr[22];
        CHECK(read(fd, fhdr, sizeof(fhdr)) == (ssize_t)sizeof(fhdr), "read frame hdr %llu", (unsigned long long)want_seq);
        uint32_t flen = (uint32_t)fhdr[0] | ((uint32_t)fhdr[1] << 8) | ((uint32_t)fhdr[2] << 16) | ((uint32_t)fhdr[3] << 24);
        uint64_t fseq = 0u; for (int i = 0; i < 8; i++) fseq |= (uint64_t)fhdr[4 + i] << (8 * i);
        uint64_t fsum = 0u; for (int i = 0; i < 8; i++) fsum |= (uint64_t)fhdr[14 + i] << (8 * i);
        size_t want_len = want_seq == 2u ? big_len : 9u;
        CHECK(fseq == want_seq && flen == want_len, "frame order/len mismatch got seq=%llu len=%u", (unsigned long long)fseq, flen);
        uint8_t *body = (uint8_t *)malloc(flen); assert(body);
        size_t got = 0u;
        while (got < flen) { ssize_t r = read(fd, body + got, flen - got); assert(r > 0); got += (size_t)r; }
        uint64_t calc = fnv1a64_update(fnv1a64(fhdr + 4, 10), body, flen);
        CHECK(calc == fsum, "checksum mismatch seq=%llu", (unsigned long long)want_seq);
        free(body);
    }
    close(fd);
    free(big);
    unlink(path);
}

int main(void) {
    test_overlapping_windows_and_peak();
    test_zero_byte_coalesce_overflow_and_oom();
    test_free_commits_before_return();
    test_append_live_frames_oversized_ordering();
    run_slab_swap_case(2u, "slab_swap_max2");
    run_slab_swap_case(256u, "slab_swap_max256");
    test_multi_session_reset();
    if (fail_count) {
        fprintf(stderr, "record_perf_heap_mark_test: %d failure(s)\n", fail_count);
        return 1;
    }
    printf("record_perf_heap_mark_test: ALL PASS\n");
    return 0;
}
