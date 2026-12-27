#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_tasks.h"

#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define TOTAL_TRIALS 50000UL
#define POOL_REUSE_TRIALS 250UL
#define MAX_TASKS 8
#define MAX_HOOKS 4
#define MAX_ITEMS 64
#define SEED_INIT UINT64_C(0x51A4E12B7C3D9F01)

#define CHECK(cond, trial, msg)                                                      \
    do {                                                                             \
        if (!(cond)) {                                                               \
            fprintf(stderr, "[fuzz] FAIL trial=%lu: %s (%s)\n",                      \
                    (unsigned long)(trial), (msg), #cond);                           \
            abort();                                                                 \
        }                                                                            \
    } while (0)

typedef struct rng_t {
    uint64_t state;
} rng_t;

static uint64_t rng_next(rng_t *rng) {
    uint64_t x = rng->state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    rng->state = x;
    return x * UINT64_C(2685821657736338717);
}

static size_t rng_range(rng_t *rng, size_t lo, size_t hi_inclusive) {
    if (lo >= hi_inclusive) {
        return lo;
    }
    return lo + (size_t)(rng_next(rng) % (hi_inclusive - lo + 1));
}

static uint64_t item_token(uint64_t trial, uint64_t index) {
    uint64_t raw = ((trial + 1) << 16) | (index + 1);
    return raw * UINT64_C(0x9E3779B97F4A7C15);
}

/* ---------- Scenario 1: MPMC Channel Conservation ---------- */

typedef struct mpmc_ctx_t {
    slime_chan_t *chan;
    slime_lock_t *lock; /* non-NULL in pipeline scenario */
    uint64_t trial;
    uint64_t total_items;
    size_t producers;
    _Atomic size_t prod_done;
    _Atomic uint64_t recv_count;
    _Atomic uint64_t recv_sum;
    _Atomic uint64_t recv_xor;
    /* Guarded solely by `lock` (plain non-atomic so TSan checks mutual exclusion). */
    uint64_t lk_count;
    uint64_t lk_sum;
    uint64_t lk_xor;
} mpmc_ctx_t;

typedef struct mpmc_prod_t {
    mpmc_ctx_t *shared;
    uint64_t start;
    uint32_t yield_mask;
} mpmc_prod_t;

static slime_task_poll_t mpmc_prod_step(slime_task_frame_t *frame, void *arg) {
    mpmc_prod_t *p = (mpmc_prod_t *)arg;
    mpmc_ctx_t *s = p->shared;
    uint64_t idx = 0;
    uint64_t ticks = 0;
    (void)slime_frame_read_bytes(frame, 0, &idx, sizeof(idx));
    (void)slime_frame_read_bytes(frame, 8, &ticks, sizeof(ticks));

    if (ticks == 0 && p->start > 0) {
        idx = p->start;
        (void)slime_frame_write_bytes(frame, 0, &idx, sizeof(idx));
    }
    ticks++;
    (void)slime_frame_write_bytes(frame, 8, &ticks, sizeof(ticks));

    if (frame->state_tag == 1) {
        int sr = slime_chan_take_send_result(s->chan, frame->id);
        if (sr == 1) {
            frame->state_tag = 0;
            idx += (uint64_t)s->producers;
            (void)slime_frame_write_bytes(frame, 0, &idx, sizeof(idx));
        } else if (sr < 0) {
            return SLIME_POLL_CANCELLED;
        } else {
            return SLIME_POLL_PENDING;
        }
    }

    if (idx >= s->total_items) {
        size_t done = atomic_fetch_add_explicit(&s->prod_done, 1, memory_order_acq_rel) + 1;
        if (done == s->producers) {
            slime_chan_close(s->chan, frame->id);
        }
        return SLIME_POLL_COMPLETED;
    }

    if ((ticks & 3U) == p->yield_mask) {
        return SLIME_POLL_YIELDED;
    }

    uint64_t val = item_token(s->trial, idx);
    int r = slime_chan_poll_send(s->chan, frame->id, &val);
    CHECK(r != SLIME_CHAN_NO_MEMORY, s->trial, "channel registration allocation");
    if (r == 1) {
        idx += (uint64_t)s->producers;
        (void)slime_frame_write_bytes(frame, 0, &idx, sizeof(idx));
        return SLIME_POLL_YIELDED;
    }
    if (r == 0) {
        frame->state_tag = 1;
        return SLIME_POLL_PENDING;
    }
    return SLIME_POLL_CANCELLED;
}

static slime_task_poll_t mpmc_cons_step(slime_task_frame_t *frame, void *arg) {
    mpmc_ctx_t *s = (mpmc_ctx_t *)arg;
    if (frame->state_tag == 0) {
        uint64_t val = 0;
        int r = slime_chan_poll_recv(s->chan, frame->id, &val);
        CHECK(r != SLIME_CHAN_NO_MEMORY, s->trial, "channel registration allocation");
        if (r == 1) {
            if (!s->lock) {
                atomic_fetch_add_explicit(&s->recv_count, 1, memory_order_relaxed);
                atomic_fetch_add_explicit(&s->recv_sum, val, memory_order_relaxed);
                atomic_fetch_xor_explicit(&s->recv_xor, val, memory_order_relaxed);
                return SLIME_POLL_YIELDED;
            }
            (void)slime_frame_write_bytes(frame, 0, &val, sizeof(val));
            frame->state_tag = 1;
        } else if (r == 0) {
            return SLIME_POLL_PENDING;
        } else {
            return SLIME_POLL_COMPLETED;
        }
    }
    if (!slime_lock_poll_acquire(s->lock, frame->id)) {
        return SLIME_POLL_PENDING;
    }
    uint64_t val = 0;
    (void)slime_frame_read_bytes(frame, 0, &val, sizeof(val));
    s->lk_count++;
    s->lk_sum += val;
    s->lk_xor ^= val;
    CHECK(slime_lock_release(s->lock, frame->id), s->trial, "pipeline lock release");
    frame->state_tag = 0;
    return SLIME_POLL_YIELDED;
}

static void run_mpmc_trial(slime_task_pool_t *pool, rng_t *rng, size_t trial, bool with_lock) {
    size_t cap = rng_range(rng, 1, 8);
    size_t producers = rng_range(rng, 1, 4);
    size_t consumers = rng_range(rng, 1, 4);
    uint64_t total_items = (uint64_t)rng_range(rng, 4, 28);

    mpmc_ctx_t ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.chan = slime_chan_create(pool, cap, sizeof(uint64_t), "fuzz_ch");
    CHECK(ctx.chan != NULL, trial, "chan create");
    if (with_lock) {
        ctx.lock = slime_lock_create(pool, "fuzz_pipe_lk");
        CHECK(ctx.lock != NULL, trial, "pipeline lock create");
    }
    ctx.trial = (uint64_t)trial;
    ctx.total_items = total_items;
    ctx.producers = producers;
    atomic_init(&ctx.prod_done, 0);
    atomic_init(&ctx.recv_count, 0);
    atomic_init(&ctx.recv_sum, 0);
    atomic_init(&ctx.recv_xor, 0);

    slime_task_scope_t *scope = slime_task_scope_create(pool);
    CHECK(scope != NULL, trial, "scope create");
    mpmc_prod_t pargs[4];
    for (size_t i = 0; i < producers; i++) {
        pargs[i].shared = &ctx;
        pargs[i].start = (uint64_t)i;
        pargs[i].yield_mask = (uint32_t)rng_range(rng, 0, 3);
        slime_task_id_t tid = slime_task_scope_spawn(scope, 16, "mpmc_prod", mpmc_prod_step, &pargs[i]);
        CHECK(tid != 0, trial, "spawn prod");
    }
    for (size_t i = 0; i < consumers; i++) {
        slime_task_id_t tid = slime_task_scope_spawn(scope, 8, "mpmc_cons", mpmc_cons_step, &ctx);
        CHECK(tid != 0, trial, "spawn cons");
    }

    slime_scope_status_t st = slime_task_scope_join_all(scope, NULL, NULL, NULL);
    CHECK(st == SLIME_SCOPE_OK, trial, "mpmc join");

    uint64_t want_sum = 0;
    uint64_t want_xor = 0;
    for (uint64_t i = 0; i < total_items; i++) {
        uint64_t v = item_token((uint64_t)trial, i);
        want_sum += v;
        want_xor ^= v;
    }
    if (with_lock) {
        CHECK(ctx.lk_count == total_items, trial, "pipeline count conservation");
        CHECK(ctx.lk_sum == want_sum, trial, "pipeline sum conservation");
        CHECK(ctx.lk_xor == want_xor, trial, "pipeline xor conservation");
    } else {
        CHECK(atomic_load(&ctx.recv_count) == total_items, trial, "mpmc count conservation");
        CHECK(atomic_load(&ctx.recv_sum) == want_sum, trial, "mpmc sum conservation");
        CHECK(atomic_load(&ctx.recv_xor) == want_xor, trial, "mpmc xor conservation");
    }

    slime_task_scope_destroy(scope);
    slime_lock_destroy(ctx.lock);
    slime_chan_destroy(ctx.chan);
}

/* ---------- Scenario 2: Fair Ticket Lock Mutual Exclusion ---------- */

typedef struct lock_ctx_t {
    slime_lock_t *locks[2];
    size_t num_locks;
    uint64_t trial;
    /* Plain non-atomic fields guarded by locks[0] / locks[1]. */
    uint64_t in_cs[2];
    uint64_t count[2];
    uint64_t sum[2];
} lock_ctx_t;

typedef struct lock_worker_t {
    lock_ctx_t *shared;
    uint64_t iters;
    uint64_t seed;
} lock_worker_t;

static slime_task_poll_t lock_worker_step(slime_task_frame_t *frame, void *arg) {
    lock_worker_t *w = (lock_worker_t *)arg;
    lock_ctx_t *s = w->shared;
    uint64_t done = 0;
    (void)slime_frame_read_bytes(frame, 0, &done, sizeof(done));
    if (done >= w->iters) {
        return SLIME_POLL_COMPLETED;
    }
    if (frame->state_tag == 0) {
        if (!slime_lock_poll_acquire(s->locks[0], frame->id)) {
            return SLIME_POLL_PENDING;
        }
        CHECK(s->in_cs[0] == 0, s->trial, "lock0 mutual exclusion");
        s->in_cs[0] = frame->id;
        s->count[0]++;
        s->sum[0] += w->seed + done;
        frame->state_tag = s->num_locks == 2 ? 1 : 2;
        return SLIME_POLL_YIELDED;
    }
    if (frame->state_tag == 1) {
        if (!slime_lock_poll_acquire(s->locks[1], frame->id)) {
            return SLIME_POLL_PENDING;
        }
        CHECK(s->in_cs[1] == 0, s->trial, "lock1 mutual exclusion");
        s->in_cs[1] = frame->id;
        s->count[1]++;
        s->sum[1] += (w->seed ^ done) + 3;
        s->in_cs[1] = 0;
        CHECK(slime_lock_release(s->locks[1], frame->id), s->trial, "lock1 release");
        frame->state_tag = 2;
        return SLIME_POLL_YIELDED;
    }
    CHECK(s->in_cs[0] == frame->id, s->trial, "lock0 owner invariant");
    s->in_cs[0] = 0;
    CHECK(slime_lock_release(s->locks[0], frame->id), s->trial, "lock0 release");
    done++;
    (void)slime_frame_write_bytes(frame, 0, &done, sizeof(done));
    frame->state_tag = 0;
    return SLIME_POLL_YIELDED;
}

static void run_lock_mutex_trial(slime_task_pool_t *pool, rng_t *rng, size_t trial) {
    size_t num_locks = rng_range(rng, 1, 2);
    size_t num_tasks = rng_range(rng, 2, 5);
    lock_ctx_t ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.num_locks = num_locks;
    ctx.trial = (uint64_t)trial;
    ctx.locks[0] = slime_lock_create(pool, "fuzz_l0");
    CHECK(ctx.locks[0] != NULL, trial, "lock0 create");
    if (num_locks == 2) {
        ctx.locks[1] = slime_lock_create(pool, "fuzz_l1");
        CHECK(ctx.locks[1] != NULL, trial, "lock1 create");
    }

    slime_task_scope_t *scope = slime_task_scope_create(pool);
    CHECK(scope != NULL, trial, "scope create");
    lock_worker_t args[5];
    uint64_t want_count = 0;
    uint64_t want_sum0 = 0;
    uint64_t want_sum1 = 0;
    for (size_t i = 0; i < num_tasks; i++) {
        uint64_t iters = (uint64_t)rng_range(rng, 2, 8);
        uint64_t seed = rng_next(rng) & UINT64_C(0xFFFF);
        args[i].shared = &ctx;
        args[i].iters = iters;
        args[i].seed = seed;
        want_count += iters;
        for (uint64_t k = 0; k < iters; k++) {
            want_sum0 += seed + k;
            if (num_locks == 2) {
                want_sum1 += (seed ^ k) + 3;
            }
        }
        slime_task_id_t tid = slime_task_scope_spawn(scope, 8, "lk_worker", lock_worker_step, &args[i]);
        CHECK(tid != 0, trial, "spawn lk worker");
    }

    slime_scope_status_t st = slime_task_scope_join_all(scope, NULL, NULL, NULL);
    CHECK(st == SLIME_SCOPE_OK, trial, "lock mutex join");
    CHECK(ctx.in_cs[0] == 0 && ctx.count[0] == want_count && ctx.sum[0] == want_sum0,
          trial, "lock0 final invariant");
    if (num_locks == 2) {
        CHECK(ctx.in_cs[1] == 0 && ctx.count[1] == want_count && ctx.sum[1] == want_sum1,
              trial, "lock1 final invariant");
    }

    slime_task_scope_destroy(scope);
    slime_lock_destroy(ctx.locks[1]);
    slime_lock_destroy(ctx.locks[0]);
}

/* ---------- Scenario 3: Cancellation + LIFO @on_cancel + Non-Stranding ---------- */

typedef struct hook_rec_t {
    uint64_t trial;
    uint32_t expected_slots[MAX_HOOKS];
    uint32_t num_registered;
    _Atomic uint32_t seen_count;
} hook_rec_t;

static void record_cancel_hook(slime_task_frame_t *frame, uint32_t slot, void *ctx) {
    (void)frame;
    hook_rec_t *rec = (hook_rec_t *)ctx;
    uint32_t idx = atomic_fetch_add_explicit(&rec->seen_count, 1, memory_order_acq_rel);
    CHECK(idx < rec->num_registered, rec->trial, "extra on_cancel invocation");
    uint32_t want = rec->expected_slots[rec->num_registered - 1 - idx];
    CHECK(slot == want, rec->trial, "on_cancel not in LIFO reverse order");
}

static void register_hooks(slime_task_frame_t *frame, hook_rec_t *rec) {
    for (uint32_t i = 0; i < rec->num_registered; i++) {
        CHECK(slime_frame_register_on_cancel(frame, rec->expected_slots[i], "res",
                                             record_cancel_hook, rec),
              rec->trial, "register on_cancel");
    }
}

typedef struct cancel_lock_holder_t {
    slime_lock_t *lock;
    slime_chan_t *gate;
    _Atomic int held;
    uint64_t trial;
} cancel_lock_holder_t;

static slime_task_poll_t cancel_lock_holder_step(slime_task_frame_t *frame, void *arg) {
    cancel_lock_holder_t *h = (cancel_lock_holder_t *)arg;
    if (frame->state_tag == 0) {
        if (!slime_lock_poll_acquire(h->lock, frame->id)) {
            return SLIME_POLL_PENDING;
        }
        atomic_store_explicit(&h->held, 1, memory_order_release);
        frame->state_tag = 1;
    }
    uint64_t sig = 0;
    int r = slime_chan_poll_recv(h->gate, frame->id, &sig);
    CHECK(r != SLIME_CHAN_NO_MEMORY, h->trial, "channel registration allocation");
    if (r == 0) {
        return SLIME_POLL_PENDING;
    }
    CHECK(slime_lock_release(h->lock, frame->id), h->trial, "cancel holder release");
    return SLIME_POLL_COMPLETED;
}

typedef struct cancel_lock_waiter_t {
    slime_lock_t *lock;
    hook_rec_t rec;
    _Atomic int polled;
    _Atomic int got;
    uint64_t trial;
} cancel_lock_waiter_t;

static slime_task_poll_t cancel_lock_waiter_step(slime_task_frame_t *frame, void *arg) {
    cancel_lock_waiter_t *w = (cancel_lock_waiter_t *)arg;
    if (frame->state_tag == 0) {
        if (w->rec.num_registered > 0) {
            register_hooks(frame, &w->rec);
        }
        frame->state_tag = 1;
    }
    bool got = slime_lock_poll_acquire(w->lock, frame->id);
    atomic_store_explicit(&w->polled, 1, memory_order_release);
    if (!got) {
        return SLIME_POLL_PENDING;
    }
    atomic_store_explicit(&w->got, 1, memory_order_release);
    CHECK(slime_lock_release(w->lock, frame->id), w->trial, "waiter release");
    return SLIME_POLL_COMPLETED;
}

static void init_hook_rec(hook_rec_t *rec, rng_t *rng, size_t trial, uint32_t count) {
    rec->trial = (uint64_t)trial;
    rec->num_registered = count;
    atomic_init(&rec->seen_count, 0);
    for (uint32_t i = 0; i < count; i++) {
        rec->expected_slots[i] = (uint32_t)(10 + i * 7 + (uint32_t)rng_range(rng, 0, 5));
    }
}

static void run_cancel_lock_trial(slime_task_pool_t *pool, bool deterministic, rng_t *rng, size_t trial) {
    size_t n_cancel = rng_range(rng, 1, 3);
    size_t n_surv = rng_range(rng, 1, 2);

    slime_lock_t *lk = slime_lock_create(pool, "cancel_lk");
    slime_chan_t *gate = slime_chan_create(pool, 1, sizeof(uint64_t), "cancel_gate");
    CHECK(lk && gate, trial, "cancel lock/gate create");

    slime_task_scope_t *s_hold = slime_task_scope_create(pool);
    slime_task_scope_t *s_cancel = slime_task_scope_create(pool);
    slime_task_scope_t *s_surv = slime_task_scope_create(pool);
    CHECK(s_hold && s_cancel && s_surv, trial, "cancel scopes create");

    cancel_lock_holder_t holder;
    holder.lock = lk;
    holder.gate = gate;
    holder.trial = (uint64_t)trial;
    atomic_init(&holder.held, 0);
    slime_task_id_t th = slime_task_scope_spawn(s_hold, 0, "c_hold", cancel_lock_holder_step, &holder);
    CHECK(th != 0, trial, "spawn holder");

    if (deterministic) {
        CHECK(slime_task_pool_step_specific(pool, th), trial, "step holder");
    } else {
        while (!atomic_load_explicit(&holder.held, memory_order_acquire)) {
            struct timespec ts = { 0, 50000L };
            nanosleep(&ts, NULL);
        }
    }

    cancel_lock_waiter_t cwaiters[3];
    slime_task_id_t tc[3];
    for (size_t i = 0; i < n_cancel; i++) {
        memset(&cwaiters[i], 0, sizeof(cwaiters[i]));
        cwaiters[i].lock = lk;
        cwaiters[i].trial = (uint64_t)trial;
        init_hook_rec(&cwaiters[i].rec, rng, trial, (uint32_t)rng_range(rng, 1, 3));
        atomic_init(&cwaiters[i].polled, 0);
        atomic_init(&cwaiters[i].got, 0);
        tc[i] = slime_task_scope_spawn(s_cancel, 0, "c_wait", cancel_lock_waiter_step, &cwaiters[i]);
        CHECK(tc[i] != 0, trial, "spawn c_wait");
        if (deterministic) {
            CHECK(slime_task_pool_step_specific(pool, tc[i]), trial, "step c_wait");
        }
    }

    cancel_lock_waiter_t swaiters[2];
    slime_task_id_t ts_ids[2];
    for (size_t i = 0; i < n_surv; i++) {
        memset(&swaiters[i], 0, sizeof(swaiters[i]));
        swaiters[i].lock = lk;
        swaiters[i].trial = (uint64_t)trial;
        init_hook_rec(&swaiters[i].rec, rng, trial, 0);
        atomic_init(&swaiters[i].polled, 0);
        atomic_init(&swaiters[i].got, 0);
        ts_ids[i] = slime_task_scope_spawn(s_surv, 0, "s_wait", cancel_lock_waiter_step, &swaiters[i]);
        CHECK(ts_ids[i] != 0, trial, "spawn s_wait");
        if (deterministic) {
            CHECK(slime_task_pool_step_specific(pool, ts_ids[i]), trial, "step s_wait");
        }
    }

    if (!deterministic) {
        /* Wait until waiters actually polled once in half of trials; race in the other half. */
        if ((rng_next(rng) & 1U) == 0) {
            for (size_t i = 0; i < n_cancel; i++) {
                while (!atomic_load_explicit(&cwaiters[i].polled, memory_order_acquire)) {
                    struct timespec ts = { 0, 20000L };
                    nanosleep(&ts, NULL);
                }
            }
            for (size_t i = 0; i < n_surv; i++) {
                while (!atomic_load_explicit(&swaiters[i].polled, memory_order_acquire)) {
                    struct timespec ts = { 0, 20000L };
                    nanosleep(&ts, NULL);
                }
            }
        }
    }

    slime_task_scope_cancel_all(s_cancel);
    CHECK(slime_task_scope_join_all(s_cancel, NULL, NULL, NULL) == SLIME_SCOPE_OK,
          trial, "join s_cancel");
    for (size_t i = 0; i < n_cancel; i++) {
        uint32_t seen = atomic_load_explicit(&cwaiters[i].rec.seen_count, memory_order_acquire);
        if (atomic_load_explicit(&cwaiters[i].polled, memory_order_acquire)) {
            CHECK(seen == cwaiters[i].rec.num_registered, trial, "cancelled lock waiter unwound all hooks");
        }
        CHECK(atomic_load_explicit(&cwaiters[i].got, memory_order_acquire) == 0,
              trial, "cancelled waiter should not acquire held lock");
    }

    slime_chan_close(gate, 0);
    CHECK(slime_task_scope_join_all(s_hold, NULL, NULL, NULL) == SLIME_SCOPE_OK, trial, "join s_hold");
    CHECK(slime_task_scope_join_all(s_surv, NULL, NULL, NULL) == SLIME_SCOPE_OK, trial, "join s_surv");
    for (size_t i = 0; i < n_surv; i++) {
        CHECK(atomic_load_explicit(&swaiters[i].got, memory_order_acquire) == 1,
              trial, "survivor lock waiter stranded");
    }

    slime_task_scope_destroy(s_surv);
    slime_task_scope_destroy(s_cancel);
    slime_task_scope_destroy(s_hold);
    slime_chan_destroy(gate);
    slime_lock_destroy(lk);
}

typedef struct cancel_chan_task_t {
    slime_chan_t *chan;
    hook_rec_t rec;
    uint64_t send_val;
    _Atomic int polled;
    _Atomic int done;
    _Atomic uint64_t got_val;
    bool is_send;
} cancel_chan_task_t;

static slime_task_poll_t cancel_chan_step(slime_task_frame_t *frame, void *arg) {
    cancel_chan_task_t *t = (cancel_chan_task_t *)arg;
    if (frame->state_tag == 0) {
        if (t->rec.num_registered > 0) {
            register_hooks(frame, &t->rec);
        }
        frame->state_tag = 1;
    }
    if (!t->is_send) {
        uint64_t v = 0;
        int r = slime_chan_poll_recv(t->chan, frame->id, &v);
        CHECK(r != SLIME_CHAN_NO_MEMORY, t->rec.trial, "channel registration allocation");
        atomic_store_explicit(&t->polled, 1, memory_order_release);
        if (r == 1) {
            atomic_store_explicit(&t->got_val, v, memory_order_release);
            atomic_store_explicit(&t->done, 1, memory_order_release);
            return SLIME_POLL_COMPLETED;
        }
        if (r == 0) {
            return SLIME_POLL_PENDING;
        }
        return SLIME_POLL_CANCELLED;
    }
    if (frame->state_tag == 1) {
        int r = slime_chan_poll_send(t->chan, frame->id, &t->send_val);
        CHECK(r != SLIME_CHAN_NO_MEMORY, t->rec.trial, "channel registration allocation");
        atomic_store_explicit(&t->polled, 1, memory_order_release);
        if (r == 1) {
            atomic_store_explicit(&t->done, 1, memory_order_release);
            return SLIME_POLL_COMPLETED;
        }
        if (r == 0) {
            frame->state_tag = 2;
            return SLIME_POLL_PENDING;
        }
        return SLIME_POLL_CANCELLED;
    }
    int sr = slime_chan_take_send_result(t->chan, frame->id);
    if (sr == 1) {
        atomic_store_explicit(&t->done, 1, memory_order_release);
        return SLIME_POLL_COMPLETED;
    }
    if (sr < 0) {
        return SLIME_POLL_CANCELLED;
    }
    return SLIME_POLL_PENDING;
}

static void run_cancel_chan_trial(slime_task_pool_t *pool, bool deterministic, rng_t *rng, size_t trial) {
    bool is_send = (rng_next(rng) & 1U) != 0;
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "cancel_ch");
    CHECK(ch != NULL, trial, "cancel chan create");
    uint64_t prefill = UINT64_C(0x1111222233334444);
    if (is_send) {
        CHECK(slime_chan_poll_send(ch, 0, &prefill) == 1, trial, "prefill");
    }

    slime_task_scope_t *s_cancel = slime_task_scope_create(pool);
    slime_task_scope_t *s_surv = slime_task_scope_create(pool);
    CHECK(s_cancel && s_surv, trial, "cancel chan scopes create");

    cancel_chan_task_t ct;
    memset(&ct, 0, sizeof(ct));
    ct.chan = ch;
    ct.send_val = UINT64_C(0xBAD0BAD0BAD0BAD0);
    ct.is_send = is_send;
    init_hook_rec(&ct.rec, rng, trial, (uint32_t)rng_range(rng, 1, 3));
    atomic_init(&ct.polled, 0);
    atomic_init(&ct.done, 0);
    atomic_init(&ct.got_val, 0);

    cancel_chan_task_t st;
    memset(&st, 0, sizeof(st));
    st.chan = ch;
    st.send_val = item_token((uint64_t)trial, 7);
    st.is_send = is_send;
    init_hook_rec(&st.rec, rng, trial, 0);
    atomic_init(&st.polled, 0);
    atomic_init(&st.done, 0);
    atomic_init(&st.got_val, 0);

    slime_task_id_t tc = slime_task_scope_spawn(s_cancel, 0, "cc_wait", cancel_chan_step, &ct);
    slime_task_id_t ts_id = slime_task_scope_spawn(s_surv, 0, "cs_wait", cancel_chan_step, &st);
    CHECK(tc && ts_id, trial, "spawn chan cancel tasks");

    if (deterministic) {
        CHECK(slime_task_pool_step_specific(pool, tc), trial, "step cc_wait");
        CHECK(slime_task_pool_step_specific(pool, ts_id), trial, "step cs_wait");
    } else {
        while (!atomic_load_explicit(&ct.polled, memory_order_acquire)
               || !atomic_load_explicit(&st.polled, memory_order_acquire)) {
            struct timespec ts = { 0, 20000L };
            nanosleep(&ts, NULL);
        }
    }

    slime_task_scope_cancel_all(s_cancel);
    CHECK(slime_task_scope_join_all(s_cancel, NULL, NULL, NULL) == SLIME_SCOPE_OK,
          trial, "join chan s_cancel");
    CHECK(atomic_load_explicit(&ct.rec.seen_count, memory_order_acquire) == ct.rec.num_registered,
          trial, "cancelled chan waiter unwound hooks");

    if (is_send) {
        uint64_t got1 = 0, got2 = 0;
        CHECK(slime_chan_poll_recv(ch, 0, &got1) == 1, trial, "drain prefill");
        CHECK(got1 == prefill, trial, "prefill value intact");
        CHECK(slime_chan_poll_recv(ch, 0, &got2) == 1, trial, "drain survivor send");
        CHECK(got2 == st.send_val, trial, "cancelled sender item leaked into channel");
    } else {
        uint64_t want = item_token((uint64_t)trial, 9);
        CHECK(slime_chan_poll_send(ch, 0, &want) == 1, trial, "send for survivor recv");
    }

    /* Deterministic join_all returns immediately if survivor is stranded. */
    CHECK(slime_task_scope_join_all(s_surv, NULL, NULL, NULL) == SLIME_SCOPE_OK,
          trial, "join chan s_surv");
    CHECK(atomic_load_explicit(&st.done, memory_order_acquire) == 1,
          trial, "survivor chan waiter stranded by cancelled waiter");
    if (!is_send) {
        CHECK(atomic_load_explicit(&st.got_val, memory_order_acquire) == item_token((uint64_t)trial, 9),
              trial, "survivor recv value mismatch");
    }

    slime_task_scope_destroy(s_surv);
    slime_task_scope_destroy(s_cancel);
    slime_chan_destroy(ch);
}

typedef struct trap_sib_ctx_t {
    slime_chan_t *ch;
    hook_rec_t rec;
    _Atomic int armed;
} trap_sib_ctx_t;

static slime_task_poll_t trap_sib_step(slime_task_frame_t *frame, void *arg) {
    trap_sib_ctx_t *s = (trap_sib_ctx_t *)arg;
    if (frame->state_tag == 0) {
        register_hooks(frame, &s->rec);
        atomic_store_explicit(&s->armed, 1, memory_order_release);
        frame->state_tag = 1;
    }
    uint64_t v = 0;
    int r = slime_chan_poll_recv(s->ch, frame->id, &v);
    CHECK(r != SLIME_CHAN_NO_MEMORY, s->rec.trial, "channel registration allocation");
    if (r == 0) {
        return SLIME_POLL_PENDING;
    }
    return SLIME_POLL_CANCELLED;
}

static slime_task_poll_t fuzz_trap_step(slime_task_frame_t *frame, void *arg) {
    (void)arg;
    frame->trap_msg = "fuzz_trap";
    return SLIME_POLL_TRAPPED;
}

static void run_sibling_trap_trial(slime_task_pool_t *pool, bool deterministic, rng_t *rng, size_t trial) {
    size_t n_sib = rng_range(rng, 1, 3);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "trap_gate");
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    CHECK(ch && scope, trial, "trap setup");

    trap_sib_ctx_t sibs[3];
    slime_task_id_t ids[3];
    for (size_t i = 0; i < n_sib; i++) {
        memset(&sibs[i], 0, sizeof(sibs[i]));
        sibs[i].ch = ch;
        init_hook_rec(&sibs[i].rec, rng, trial, (uint32_t)rng_range(rng, 1, 3));
        atomic_init(&sibs[i].armed, 0);
        ids[i] = slime_task_scope_spawn(scope, 0, "trap_sib", trap_sib_step, &sibs[i]);
        CHECK(ids[i] != 0, trial, "spawn trap sib");
        if (deterministic) {
            CHECK(slime_task_pool_step_specific(pool, ids[i]), trial, "step trap sib");
        }
    }
    if (!deterministic) {
        for (size_t i = 0; i < n_sib; i++) {
            while (!atomic_load_explicit(&sibs[i].armed, memory_order_acquire)) {
                struct timespec ts = { 0, 20000L };
                nanosleep(&ts, NULL);
            }
        }
    }
    CHECK(slime_task_scope_spawn(scope, 0, "trap_boom", fuzz_trap_step, NULL) != 0,
          trial, "spawn trap boom");

    slime_task_id_t trap_id = 0;
    const char *trap_msg = NULL;
    CHECK(slime_task_scope_join_all(scope, &trap_id, &trap_msg, NULL) == SLIME_SCOPE_TRAPPED,
          trial, "trap status");
    CHECK(trap_id != 0 && trap_msg && strcmp(trap_msg, "fuzz_trap") == 0,
          trial, "trap metadata");
    for (size_t i = 0; i < n_sib; i++) {
        CHECK(atomic_load_explicit(&sibs[i].rec.seen_count, memory_order_acquire)
                  == sibs[i].rec.num_registered,
              trial, "sibling trap unwind count");
    }

    slime_task_scope_destroy(scope);
    slime_chan_destroy(ch);
}

/* ---------- Scenario 4: Deterministic Deadlock Detection ---------- */

typedef struct dl_fuzz_ctx_t {
    slime_lock_t *hold;
    slime_lock_t *want;
    size_t *acquired;
    size_t total;
} dl_fuzz_ctx_t;

static slime_task_poll_t dl_fuzz_step(slime_task_frame_t *frame, void *arg) {
    dl_fuzz_ctx_t *c = (dl_fuzz_ctx_t *)arg;
    if (frame->state_tag == 0) {
        if (!slime_lock_poll_acquire(c->hold, frame->id)) {
            return SLIME_POLL_PENDING;
        }
        frame->state_tag = 1;
        (*c->acquired)++;
        return SLIME_POLL_YIELDED;
    }
    if (*c->acquired < c->total) {
        return SLIME_POLL_YIELDED;
    }
    if (!slime_lock_poll_acquire(c->want, frame->id)) {
        return SLIME_POLL_PENDING;
    }
    (void)slime_lock_release(c->want, frame->id);
    (void)slime_lock_release(c->hold, frame->id);
    return SLIME_POLL_COMPLETED;
}

static void run_deadlock_trial(slime_task_pool_t *pool, rng_t *rng, size_t trial) {
    static const char *labels[5] = { "D0", "D1", "D2", "D3", "D4" };
    static const char *sites[5] = { "d0::lk", "d1::lk", "d2::lk", "d3::lk", "d4::lk" };
    size_t n = rng_range(rng, 2, 5);
    slime_lock_t *locks[5];
    dl_fuzz_ctx_t ctxs[5];
    size_t acquired = 0;
    for (size_t i = 0; i < n; i++) {
        locks[i] = slime_lock_create(pool, labels[i]);
        CHECK(locks[i] != NULL, trial, "dl lock create");
    }
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    CHECK(scope != NULL, trial, "dl scope create");
    for (size_t i = 0; i < n; i++) {
        ctxs[i].hold = locks[i];
        ctxs[i].want = locks[(i + 1) % n];
        ctxs[i].acquired = &acquired;
        ctxs[i].total = n;
        CHECK(slime_task_scope_spawn(scope, 0, sites[i], dl_fuzz_step, &ctxs[i]) != 0,
              trial, "dl spawn");
    }
    slime_deadlock_report_t report;
    slime_scope_status_t st = slime_task_scope_join_all(scope, NULL, NULL, &report);
    CHECK(st == SLIME_SCOPE_DEADLOCK && report.len == n, trial, "deadlock cycle len");
    for (size_t i = 0; i < report.len; i++) {
        CHECK(report.edges[i].task_site && report.edges[i].task_site[0] != '\0',
              trial, "deadlock task_site");
        CHECK(report.edges[i].holder_site && report.edges[i].holder_site[0] != '\0',
              trial, "deadlock holder_site");
    }
    slime_deadlock_report_free(&report);
    /* Cancel and drain the deadlocked scope so pool wait/holder edges are cleared before reuse. */
    slime_task_scope_cancel_all(scope);
    CHECK(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK,
          trial, "deadlock scope cancel+join");
    slime_task_scope_destroy(scope);
    for (size_t i = 0; i < n; i++) {
        slime_lock_destroy(locks[i]);
    }
}

int main(void) {
    static const size_t thread_counts[5] = { 0, 1, 2, 4, 8 };
    rng_t rng = { SEED_INIT };
    size_t c_mpmc = 0, c_pipe = 0, c_lock = 0, c_clock = 0, c_cchan = 0, c_trap = 0, c_dl = 0;

    struct timespec t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);

    slime_task_pool_t *pool = NULL;
    size_t cur_threads = 0;
    for (size_t trial = 0; trial < TOTAL_TRIALS; trial++) {
        if (trial % POOL_REUSE_TRIALS == 0) {
            slime_task_pool_destroy(pool);
            cur_threads = thread_counts[(trial / POOL_REUSE_TRIALS) % 5];
            pool = slime_task_pool_create(cur_threads, NULL, NULL);
            CHECK(pool != NULL, trial, "pool create");
        }
        bool deterministic = (cur_threads == 0);
        uint64_t pick = rng_next(&rng) % 100;
        if (deterministic && pick < 15) {
            run_deadlock_trial(pool, &rng, trial);
            c_dl++;
        } else if (pick < 40) {
            run_mpmc_trial(pool, &rng, trial, false);
            c_mpmc++;
        } else if (pick < 55) {
            run_mpmc_trial(pool, &rng, trial, true);
            c_pipe++;
        } else if (pick < 75) {
            run_lock_mutex_trial(pool, &rng, trial);
            c_lock++;
        } else if (pick < 84) {
            run_cancel_lock_trial(pool, deterministic, &rng, trial);
            c_clock++;
        } else if (pick < 92) {
            run_cancel_chan_trial(pool, deterministic, &rng, trial);
            c_cchan++;
        } else {
            run_sibling_trap_trial(pool, deterministic, &rng, trial);
            c_trap++;
        }
    }
    slime_task_pool_destroy(pool);

    clock_gettime(CLOCK_MONOTONIC, &t1);
    double secs = (double)(t1.tv_sec - t0.tv_sec) + (double)(t1.tv_nsec - t0.tv_nsec) * 1e-9;
    printf("[c11-fuzz] PASS %lu trials in %.2fs (seed=0x%016llx) "
           "mpmc=%zu pipe=%zu lock=%zu cancel_lock=%zu cancel_chan=%zu trap=%zu deadlock=%zu\n",
           (unsigned long)TOTAL_TRIALS, secs, (unsigned long long)SEED_INIT,
           c_mpmc, c_pipe, c_lock, c_clock, c_cchan, c_trap, c_dl);
    return 0;
}
