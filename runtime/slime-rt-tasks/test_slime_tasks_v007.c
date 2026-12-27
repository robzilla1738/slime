#include "slime_tasks.h"

#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct c_msg_t {
    uint32_t producer;
    uint32_t seq;
    uint32_t id;
} c_msg_t;

static void test_recv_state_and_try_send_owned(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool != NULL);
    slime_chan_t *ch = slime_chan_create(pool, 2, sizeof(c_msg_t), "v007_basic");
    assert(ch != NULL);

    c_msg_t out = {0}, rej = {0};
    assert(slime_chan_recv_state(ch, &out) == 0); /* Empty */

    c_msg_t m1 = {0, 1, 101}, m2 = {0, 2, 102}, m3 = {0, 3, 103}, m4 = {0, 4, 104};
    assert(slime_chan_try_send_owned(ch, &m1, &rej) == 1);
    assert(slime_chan_try_send_owned(ch, &m2, &rej) == 1);
    assert(slime_chan_try_send_owned(ch, &m3, &rej) == 0); /* Full */
    assert(rej.id == 103);

    slime_chan_close(ch, 0);
    assert(slime_chan_try_send_owned(ch, &m4, &rej) == -1); /* Closed */
    assert(rej.id == 104);

    /* Drain buffered values before reporting Closed. */
    assert(slime_chan_recv_state(ch, &out) == 1 && out.id == 101);
    assert(slime_chan_recv_state(ch, &out) == 1 && out.id == 102);
    assert(slime_chan_recv_state(ch, &out) == -1); /* Closed */

    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
}

static void test_rendezvous_and_deadline_expiry(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    slime_chan_t *rdv = slime_chan_create_rendezvous(pool, sizeof(c_msg_t), "rdv");
    assert(rdv != NULL);

    c_msg_t m = {7, 1, 77}, rej = {0}, out = {0};
    assert(slime_chan_try_send_owned(rdv, &m, &rej) == 0 && rej.id == 77);
    assert(slime_chan_recv_state(rdv, &out) == 0);

    slime_task_scope_t *scope = slime_task_scope_create(pool);
    (void)scope;
    /* Immediate timeout when deadline <= now */
    assert(slime_chan_poll_send_wait(rdv, 1, &m, true, 100, 100, false, &rej) == -2 && rej.id == 77);
    assert(slime_chan_poll_recv_wait(rdv, 2, true, 100, 100, false, &out) == -2);

    slime_chan_stats_t st;
    slime_chan_get_stats(rdv, &st);
    assert(st.cap == 0 && st.peak_len == 0 && st.send_waiters == 0 && st.recv_waiters == 0);

    slime_chan_close(rdv, 0);
    assert(slime_chan_recv_state(rdv, &out) == -1);
    assert(slime_chan_try_send_owned(rdv, &m, &rej) == -1 && rej.id == 77);

    slime_task_scope_destroy(scope);
    slime_chan_destroy(rdv);
    slime_task_pool_destroy(pool);
}

#define N_PROD 64
#define N_CONS 64
#define TOTAL_MSGS 100000

typedef struct prod_ctx_t {
    slime_chan_t *ch;
    uint32_t producer;
    uint32_t start_id;
    uint32_t count;
    uint32_t seq;
    bool waiting;
    _Atomic int *rem_prods;
} prod_ctx_t;

typedef struct seq_pair_t {
    uint64_t dseq;
    uint32_t seq;
} seq_pair_t;

typedef struct cons_ctx_t {
    slime_chan_t *ch;
    _Atomic uint8_t *seen;
    _Atomic uint32_t *dups;
    _Atomic uint32_t *received;
    _Atomic uint64_t *dequeue_seq;
    seq_pair_t *entries[N_PROD];
    size_t entry_len[N_PROD];
    size_t entry_cap[N_PROD];
    pthread_mutex_t *last_mu;
} cons_ctx_t;

static void c_event_hook(const slime_runtime_event_t *ev, void *ctx) {
    (void)ev; (void)ctx;
}

static slime_task_poll_t prod_step(slime_task_frame_t *frame, void *arg) {
    prod_ctx_t *p = (prod_ctx_t *)arg;
    c_msg_t rej = {0};
    for (int iter = 0; iter < 64; iter++) {
        if (p->waiting) {
            int r = slime_chan_take_send_wait_result(p->ch, frame->id, &rej);
            if (r == 0) return SLIME_POLL_PENDING;
            assert(r == 1);
            p->waiting = false;
            p->seq++;
        }
        if (p->seq >= p->count) {
            if (atomic_fetch_sub(p->rem_prods, 1) == 1) {
                slime_chan_close(p->ch, frame->id);
            }
            return SLIME_POLL_COMPLETED;
        }
        c_msg_t m = {p->producer, p->seq, p->start_id + p->seq};
        int st = slime_chan_poll_send_wait(p->ch, frame->id, &m, false, 0, 0, false, &rej);
        assert(st != SLIME_CHAN_NO_MEMORY);
        if (st == 1) {
            p->seq++;
        } else if (st == 0) {
            p->waiting = true;
            return SLIME_POLL_PENDING;
        } else {
            return SLIME_POLL_TRAPPED;
        }
    }
    return SLIME_POLL_YIELDED;
}

static slime_task_poll_t cons_step(slime_task_frame_t *frame, void *arg) {
    cons_ctx_t *c = (cons_ctx_t *)arg;
    c_msg_t m = {0};
    for (int iter = 0; iter < 64; iter++) {
        uint64_t ds = 0;
        int st = slime_chan_poll_recv_wait_seq(c->ch, frame->id, false, 0, 0, false, &m, &ds);
        assert(st != SLIME_CHAN_NO_MEMORY);
        if (st == 1) {
            uint8_t prev = atomic_exchange(&c->seen[m.id], 1);
            if (prev != 0) atomic_fetch_add(c->dups, 1);
            assert(ds > 0);
            pthread_mutex_lock(&c->last_mu[m.producer]);
            if (c->entry_len[m.producer] == c->entry_cap[m.producer]) {
                size_t nc = c->entry_cap[m.producer] == 0 ? 64 : c->entry_cap[m.producer] * 2;
                c->entries[m.producer] = (seq_pair_t *)realloc(c->entries[m.producer], nc * sizeof(seq_pair_t));
                c->entry_cap[m.producer] = nc;
            }
            c->entries[m.producer][c->entry_len[m.producer]].dseq = ds;
            c->entries[m.producer][c->entry_len[m.producer]].seq = m.seq;
            c->entry_len[m.producer]++;
            pthread_mutex_unlock(&c->last_mu[m.producer]);
            atomic_fetch_add(c->received, 1);
        } else if (st == 0) {
            return SLIME_POLL_PENDING;
        } else if (st == -1) {
            return SLIME_POLL_COMPLETED;
        } else {
            return SLIME_POLL_TRAPPED;
        }
    }
    return SLIME_POLL_YIELDED;
}

static void test_c_stress_64x64_100k_cap1(void) {
    slime_task_pool_t *pool = slime_task_pool_create(4, c_event_hook, NULL);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(c_msg_t), "stress_c");
    slime_task_scope_t *scope = slime_task_scope_create(pool);

    _Atomic int rem_prods = N_PROD;
    _Atomic uint8_t *seen = (_Atomic uint8_t *)calloc(TOTAL_MSGS, sizeof(_Atomic uint8_t));
    _Atomic uint32_t dups = 0, received = 0;
    _Atomic uint64_t dequeue_seq = 0;
    pthread_mutex_t last_mu[N_PROD];
    cons_ctx_t cctx = {0};
    cctx.ch = ch;
    cctx.seen = seen;
    cctx.dups = &dups;
    cctx.received = &received;
    cctx.dequeue_seq = &dequeue_seq;
    cctx.last_mu = last_mu;
    for (int i = 0; i < N_PROD; i++) {
        pthread_mutex_init(&last_mu[i], NULL);
    }

    prod_ctx_t pctxs[N_PROD];
    uint32_t base = TOTAL_MSGS / N_PROD, rem = TOTAL_MSGS % N_PROD, next_id = 0;
    for (uint32_t i = 0; i < N_PROD; i++) {
        uint32_t cnt = base + (i < rem ? 1u : 0u);
        pctxs[i].ch = ch;
        pctxs[i].producer = i;
        pctxs[i].start_id = next_id;
        pctxs[i].count = cnt;
        pctxs[i].seq = 0;
        pctxs[i].waiting = false;
        pctxs[i].rem_prods = &rem_prods;
        next_id += cnt;
        assert(slime_task_scope_spawn(scope, 0, "prod", prod_step, &pctxs[i]) != 0);
    }
    for (int i = 0; i < N_CONS; i++) {
        assert(slime_task_scope_spawn(scope, 0, "cons", cons_step, &cctx) != 0);
    }
    slime_scope_status_t status = slime_task_scope_join_all(scope, NULL, NULL, NULL);
    assert(status == SLIME_SCOPE_OK);
    assert(atomic_load(&dups) == 0);
    assert(atomic_load(&received) == TOTAL_MSGS);
    for (int i = 0; i < TOTAL_MSGS; i++) {
        assert(atomic_load(&seen[i]) == 1);
    }
    /* Verify every producer's full contiguous sequence arrived in strict FIFO dequeue order. */
    for (int p = 0; p < N_PROD; p++) {
        uint32_t expected_cnt = base + ((uint32_t)p < rem ? 1u : 0u);
        assert(cctx.entry_len[p] == expected_cnt);
        /* Sort by dequeue sequence stamped under chan->mu (since consumers append under last_mu). */
        for (size_t i = 1; i < cctx.entry_len[p]; i++) {
            seq_pair_t key = cctx.entries[p][i];
            size_t j = i;
            while (j > 0 && cctx.entries[p][j - 1].dseq > key.dseq) {
                cctx.entries[p][j] = cctx.entries[p][j - 1];
                j--;
            }
            cctx.entries[p][j] = key;
        }
        for (uint32_t k = 0; k < expected_cnt; k++) {
            assert(cctx.entries[p][k].seq == k);
            if (k > 0) {
                assert(cctx.entries[p][k].dseq > cctx.entries[p][k - 1].dseq);
            }
        }
        free(cctx.entries[p]);
    }
    slime_chan_stats_t st;
    slime_chan_get_stats(ch, &st);
    assert(st.sent_total == TOTAL_MSGS && st.recv_total == TOTAL_MSGS);
    assert(st.peak_len <= 1);
    assert(st.peak_send_waiters <= N_PROD);
    assert(st.peak_recv_waiters <= N_CONS);
    assert(st.send_waiters == 0 && st.recv_waiters == 0);
    assert(slime_chan_waiter_count(ch) == 0);
    assert(slime_task_pool_parked_count(pool) == 0);

    for (int i = 0; i < N_PROD; i++) pthread_mutex_destroy(&last_mu[i]);
    free(seen);
    slime_task_scope_destroy(scope);
    slime_chan_destroy(ch);
    slime_task_pool_destroy(pool);
}

int main(void) {
    test_recv_state_and_try_send_owned();
    test_rendezvous_and_deadline_expiry();
    test_c_stress_64x64_100k_cap1();
    printf("PASS slime_tasks v0.0.7 C11 tests (including 64x64 100k cap-1)\n");
    return 0;
}
