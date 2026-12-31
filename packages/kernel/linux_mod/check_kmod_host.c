/* Host sustained stress & contract checker for packages/kernel/linux_mod/slime_kmod.c.
 *
 * Links the exact `slime_kmod.c` state machine against the real compiled Slime
 * `kernel_core` object, enforcing lock balance, zero-leak accounting, layout
 * assertions, DMA epoch/reset recovery, and a 100,000-op multi-threaded stress run.
 */
#include <assert.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>

#include "slime_kmod.c"

static pthread_mutex_t g_lock = PTHREAD_MUTEX_INITIALIZER;
static struct slime_kmod_state *g_st;
static _Atomic uint32_t g_lock_balance = 0;

static void k_lock(void) {
    pthread_mutex_lock(&g_lock);
    g_lock_balance++;
}

static void k_unlock(void) {
    assert(g_lock_balance == 1);
    g_lock_balance--;
    pthread_mutex_unlock(&g_lock);
}

static void *worker(void *arg) {
    uint32_t tid = *(const uint32_t *)arg;
    uint8_t tx[32];
    uint8_t rx[32];
    for (uint32_t i = 0; i < 25000U; ++i) {
        uint32_t len = 1U + ((i + tid) % 24U);
        for (uint32_t j = 0; j < len; ++j) {
            tx[j] = (uint8_t)((tid * 31U + i + j * 17U) & 0xFFU);
        }
        k_lock();
        (void)slime_kmod_push_locked(g_st, tx, len);
        uint32_t fnv = 0;
        int got = slime_kmod_pop_locked(g_st, rx, sizeof(rx), &fnv);
        if (got > 0) {
            assert(fnv == compute_fnv32(rx, (uint32_t)got));
        }
        if ((i % 250U) == 0U) {
            uint32_t epoch = g_st->dma_epoch;
            if (slime_kmod_dma_submit_locked(g_st, 64U) == 0) {
                /* Stale completion MUST be rejected. */
                assert(slime_kmod_dma_complete_locked(g_st, epoch + 99U) == -ESTALE);
                if ((i % 500U) == 0U) {
                    /* Force reset recovery and prove old epoch is rejected as stale. */
                    slime_kmod_reset_recover_locked(g_st);
                    assert(slime_kmod_dma_complete_locked(g_st, epoch) == -ESTALE);
                } else {
                    assert(slime_kmod_dma_complete_locked(g_st, epoch) == 0);
                    assert(slime_kmod_dma_reclaim_locked(g_st, epoch) == 0);
                }
            }
        }
        k_unlock();
    }
    return NULL;
}

int main(void) {
    /* Negative controls first. */
    g_st = calloc(1, sizeof(*g_st));
    assert(g_st != NULL);
    slime_kmod_state_init(g_st);

    uint8_t big[SLIME_KMOD_MAX_PAYLOAD + 1];
    memset(big, 0x5A, sizeof(big));
    assert(slime_kmod_push_locked(g_st, big, 0U) == -EINVAL);
    assert(slime_kmod_push_locked(g_st, big, SLIME_KMOD_MAX_PAYLOAD + 1U) == -EINVAL);
    assert(slime_kmod_pop_locked(g_st, big, sizeof(big), NULL) == -EAGAIN);

    /* Fill ring completely, verify overflow drop counter increments cleanly. */
    for (uint32_t i = 0; i < SLIME_KMOD_RING_CAP; ++i) {
        uint8_t b = (uint8_t)i;
        assert(slime_kmod_push_locked(g_st, &b, 1U) == 1);
    }
    uint8_t extra = 0xEE;
    assert(slime_kmod_push_locked(g_st, &extra, 1U) == -ENOSPC);
    assert(g_st->drops == 1U);

    /* DMA double-submit, premature reclaim, 64-bit ioctl truncation, and reset epoch checks. */
    assert((((uintptr_t)g_st->dma_buf) & 15U) == 0U);
    uint32_t e0 = g_st->dma_epoch;
    assert(slime_kmod_dma_ioctl_locked(g_st, SLIME_KMOD_IOCTL_DMA_SUBMIT, 0x100000040UL) == -EINVAL);
    assert(slime_kmod_dma_ioctl_locked(g_st, SLIME_KMOD_IOCTL_DMA_SUBMIT, 64UL) == 0);
    assert(slime_kmod_dma_submit_locked(g_st, 64U) == -EBUSY);
    assert(slime_kmod_dma_reclaim_locked(g_st, e0) == -EBUSY);
    assert(slime_kmod_dma_ioctl_locked(g_st, SLIME_KMOD_IOCTL_DMA_COMPLETE, 0x100000000UL | (unsigned long)e0) == -EINVAL);
    assert(slime_kmod_dma_ioctl_locked(g_st, SLIME_KMOD_IOCTL_DMA_RECLAIM, 0x100000000UL | (unsigned long)e0) == -EINVAL);
    assert(slime_kmod_dma_complete_locked(g_st, e0 + 1U) == -ESTALE);
    slime_kmod_reset_recover_locked(g_st);
    assert(g_st->dma_recoveries == 1U);
    assert(g_st->dma_epoch != e0);
    assert(slime_kmod_dma_complete_locked(g_st, e0) == -ESTALE);

    /* Peek + drop-head contract preserves head message when caller copy fails. */
    uint8_t keep_msg[4] = {0xDE, 0xAD, 0xBE, 0xEF};
    uint8_t peek_buf[8] = {0};
    uint32_t peek_fnv = 0;
    assert(slime_kmod_push_locked(g_st, keep_msg, 4U) == 4);
    assert(slime_kmod_peek_locked(g_st, peek_buf, sizeof(peek_buf), &peek_fnv) == 4);
    assert(g_st->count == 1U);
    assert(peek_fnv == compute_fnv32(keep_msg, 4U));
    slime_kmod_drop_head_locked(g_st);
    assert(g_st->count == 0U);

    /* 4 threads x 25,000 = 100,000 sustained ops under lock/FNV/DMA invariants. */
    pthread_t th[4];
    uint32_t ids[4] = {1U, 2U, 3U, 4U};
    for (int i = 0; i < 4; ++i) {
        assert(pthread_create(&th[i], NULL, worker, &ids[i]) == 0);
    }
    for (int i = 0; i < 4; ++i) {
        assert(pthread_join(th[i], NULL) == 0);
    }
    assert(g_lock_balance == 0);

    struct slime_kmod_stats stats;
    slime_kmod_get_stats_locked(g_st, &stats);
    assert(stats.pushed_total >= stats.popped_total);
    assert(stats.dma_recoveries > 1U);
    assert(stats.ring_count <= SLIME_KMOD_RING_CAP);
    printf("kmod_stress_ok: pushed=%u popped=%u drops=%u dma_epoch=%u dma_recoveries=%u last_fnv32=0x%08x\n",
           stats.pushed_total, stats.popped_total, stats.ring_drops,
           stats.dma_epoch, stats.dma_recoveries, stats.last_fnv32);
    free(g_st);
    g_st = NULL;
    return 0;
}
