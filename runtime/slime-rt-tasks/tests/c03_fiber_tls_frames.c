/* C03 Round 2 regression test: slime_rt frame TLS (g_frame_depth/funcs/sites/last_site_id)
 * is isolated per fiber across st_fiber_swap yields and worker migrations.
 * Link with runtime/slime-rt-c/slime_rt.c and runtime/slime-rt-tasks/slime_tasks.c.
 */
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif
#if !defined(_WIN32)
#include <assert.h>
#include <stdint.h>
#include <stdio.h>

#include "../../slime-rt-c/slime_rt.h"
#include "../slime_tasks.h"

typedef struct FiberArg {
    slime_chan_t *ch;
    int is_a;
    uint32_t before;
    uint32_t after;
    int bad;
} FiberArg;

static slime_task_poll_t fiber_step(slime_task_frame_t *f, void *ctx) {
    (void)f;
    FiberArg *a = (FiberArg *)ctx;
    uint32_t d0 = slime_frame_push(a->is_a ? 10u : 20u);
    a->before = d0;
    slime_frame_restore(d0);
    if (a->is_a) {
        uint32_t saved[300];
        for (uint32_t i = 0; i < 300; i++) {
            saved[i] = slime_frame_push(1000u + i);
            slime_frame_set_site(saved[i], (int)(i + 1u));
            if (saved[i] != i) a->bad = 1;
        }
        uint64_t val = 0;
        (void)slime_chan_recv_wait_blocking(a->ch, UINT64_MAX, &val);
        uint32_t probe = slime_frame_push(9999u);
        a->after = probe;
        slime_frame_restore(probe);
        for (int i = 299; i >= 0; i--) {
            slime_frame_restore(saved[i]);
        }
    } else {
        uint32_t s = slime_frame_push(777u);
        if (s != 0) a->bad = 1;
        slime_frame_set_site(s, 42);
        a->after = s;
        slime_frame_restore(s);
    }
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t leak_frames_step(slime_task_frame_t *f, void *ctx) {
    (void)f;
    uint32_t *first_depth = (uint32_t *)ctx;
    *first_depth = slime_frame_push(500u);
    for (uint32_t i = 1; i < 17; i++) {
        (void)slime_frame_push(500u + i);
    }
    return SLIME_POLL_COMPLETED;
}

static slime_task_poll_t check_clean_step(slime_task_frame_t *f, void *ctx) {
    (void)f;
    uint32_t *first_depth = (uint32_t *)ctx;
    uint32_t d = slime_frame_push(900u);
    *first_depth = d;
    slime_frame_restore(d);
    return SLIME_POLL_COMPLETED;
}

static void test_fiber_reuse_clears_stale_rt_frames(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool);
    slime_task_pool_configure_fiber_cache(pool, 1);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(scope);
    uint32_t d1 = 999u, d2 = 999u;
    slime_task_id_t t1 = slime_task_scope_spawn_fiber(scope, 0, "leak", leak_frames_step, &d1);
    assert(t1 != 0 && slime_task_pool_step_specific(pool, t1));
    assert(d1 == 0u);
    slime_task_id_t t2 = slime_task_scope_spawn_fiber(scope, 0, "clean", check_clean_step, &d2);
    assert(t2 != 0 && slime_task_pool_step_specific(pool, t2));
    assert(d2 == 0u);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    puts("PASS fiber_reuse_clears_stale_rt_frames");
}

int main(void) {
    slime_task_pool_t *pool = slime_task_pool_create(0, NULL, NULL);
    assert(pool);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    slime_chan_t *ch = slime_chan_create(pool, 1, sizeof(uint64_t), "tls");
    assert(scope && ch);

    FiberArg arg_a = { ch, 1, 999u, 999u, 0 };
    FiberArg arg_b = { ch, 0, 999u, 999u, 0 };
    slime_task_id_t ta = slime_task_scope_spawn_fiber(scope, 0, "a", fiber_step, &arg_a);
    slime_task_id_t tb = slime_task_scope_spawn_fiber(scope, 0, "b", fiber_step, &arg_b);
    assert(ta != 0 && tb != 0);
    assert(slime_task_pool_step_specific(pool, ta));
    assert(slime_task_pool_step_specific(pool, tb));
    assert(arg_b.before == 0u && arg_b.after == 0u && arg_b.bad == 0);
    uint64_t msg = 1;
    assert(slime_chan_try_send(ch, &msg) == 1);
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(arg_a.before == 0u && arg_a.after == 300u && arg_a.bad == 0);

    slime_chan_destroy(ch);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    puts("PASS fiber_tls_frame_depth_isolated");
    test_fiber_reuse_clears_stale_rt_frames();
    return 0;
}
#else
int main(void) { return 0; }
#endif
