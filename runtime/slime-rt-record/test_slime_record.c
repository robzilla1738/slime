/* Multi-thread + mixed 2-word/4-word + Secret redaction + SLMRUN01 test (TSan/ASan). */
#include "slime_record.h"

#include <assert.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    slime_task_ring_t ring;
    _Atomic uint64_t *ticket;
} worker_arg_t;

static void *worker_fn(void *arg) {
    worker_arg_t *w = (worker_arg_t *)arg;
    for (uint64_t i = 0; i < 200; i++) {
        uint64_t seq = atomic_fetch_add_explicit(w->ticket, 1, memory_order_relaxed);
        if ((i % 10) == 0) {
            slime_record_cap(&w->ring, SLIME_EV_FS_META_REF, 2, seq, 0xabcULL + i, i);
        } else {
            slime_record_sync_batched(&w->ring, SLIME_EV_CHAN_SEND, 7, seq);
        }
    }
    slime_record_flush(&w->ring);
    return NULL;
}

int main(void) {
    _Atomic uint64_t ticket = 1;
    worker_arg_t args[8];
    pthread_t th[8];
    for (uint32_t t = 0; t < 8; t++) {
        assert(slime_task_ring_init(&args[t].ring, t, 2048));
        args[t].ticket = &ticket;
        assert(pthread_create(&th[t], NULL, worker_fn, &args[t]) == 0);
    }
    for (int t = 0; t < 8; t++) {
        assert(pthread_join(th[t], NULL) == 0);
        assert(!args[t].ring.wrapped && args[t].ring.dropped == 0);
        slime_run_event_t *evs = NULL;
        size_t cnt = 0;
        assert(slime_task_ring_decode(&args[t].ring, &evs, &cnt));
        assert(cnt == 200);
        if (t == 0) {
            slime_slimerun_header_t hdr;
            memset(&hdr, 0, sizeof(hdr));
            hdr.target_triple = "aarch64-apple-darwin";
            hdr.seed = 42;
            hdr.ring_tasks = 8;
            hdr.ring_bytes_per_task = 2048 * 8;
            uint8_t *bin = NULL;
            size_t blen = 0;
            assert(slime_slimerun_encode(&hdr, evs, cnt, &bin, &blen));
            assert(slime_slimerun_verify_checksum(bin, blen));
            bin[blen - 1] ^= 0xff;
            assert(!slime_slimerun_verify_checksum(bin, blen));
            free(bin);
        }
        free(evs);
        slime_task_ring_destroy(&args[t].ring);
    }

    /* Secret<T> redaction & zero-leak check */
    uint8_t snap[32];
    const uint8_t secret[] = "TOP_SECRET_API_KEY";
    memset(snap, 'A', sizeof(snap));
    memcpy(snap + 4, secret, sizeof(secret) - 1);
    assert(!slime_record_verify_no_leak(snap, sizeof(snap), secret, sizeof(secret) - 1));
    slime_record_scrub_secret(snap, sizeof(snap), 4, sizeof(secret) - 1);
    assert(slime_record_verify_no_leak(snap, sizeof(snap), secret, sizeof(secret) - 1));

    /* Null guards + mismatched 2w/4w framing rejection */
    slime_record_cap(NULL, SLIME_EV_CAP_CALL, 1, 1, 0, 0);
    slime_record_sync_batched(NULL, SLIME_EV_CHAN_SEND, 1, 1);
    slime_record_flush(NULL);
    slime_task_ring_t bad;
    assert(slime_task_ring_init(&bad, 9, 16));
    bad.words[0] = SLIME_SYNC_WORD_TAG | SLIME_EV_CAP_CALL;
    bad.words[1] = 1;
    atomic_store_explicit(&bad.flushed_cursor, 2, memory_order_release);
    slime_run_event_t *bad_evs = NULL;
    size_t bad_cnt = 0;
    assert(!slime_task_ring_decode(&bad, &bad_evs, &bad_cnt));
    bad.words[0] = SLIME_EV_CHAN_SEND;
    atomic_store_explicit(&bad.flushed_cursor, 4, memory_order_release);
    assert(!slime_task_ring_decode(&bad, &bad_evs, &bad_cnt));
    slime_task_ring_destroy(&bad);

    printf("ALL runtime/slime-rt-record tests passed.\n");
    return 0;
}
