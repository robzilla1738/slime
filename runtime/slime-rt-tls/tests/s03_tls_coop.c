/* S03 TLS cooperative non-blocking wait hook test (OpenSSL). */
#if defined(SLIME_USE_OPENSSL)
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#endif

#include "slime_tasks.h"
#include "slime_tls.h"

#include <assert.h>
#include <fcntl.h>
#include <poll.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static atomic_int g_hook_calls = 0;

static int counting_wait_hook(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    atomic_fetch_add_explicit(&g_hook_calls, 1, memory_order_relaxed);
    return slime_task_wait_fd(fd, events, deadline_ns, out_revents);
}

typedef struct {
    slime_tls_client_ctx_t *cli;
    int fd;
    int rc;
    uint64_t elapsed_ms;
} tls_hs_ctx_t;

static slime_task_poll_t tls_connect_fiber(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    tls_hs_ctx_t *c = (tls_hs_ctx_t *)arg;
    slime_tls_conn_t *conn = NULL;
    long vr = 0;
    uint64_t t0 = slime_monotonic_now_ns();
    c->rc = slime_tls_connect_fd(c->cli, c->fd, "example.com", 50u, &conn, &vr);
    c->elapsed_ms = (slime_monotonic_now_ns() - t0) / 1000000ULL;
    if (conn) slime_tls_conn_destroy(conn);
    return SLIME_POLL_COMPLETED;
}

int main(void) {
    slime_tls_set_wait_hook(counting_wait_hook);
    slime_tls_client_ctx_t *cli = NULL;
    assert(slime_tls_client_ctx_create(NULL, true, 0x0304U, "http/1.1", &cli) == SLIME_TLS_OK);

    int sp[2];
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, sp) == 0);
    int fl = fcntl(sp[0], F_GETFL, 0);
    assert(fl >= 0 && fcntl(sp[0], F_SETFL, fl | O_NONBLOCK) == 0);

    slime_task_pool_t *pool = slime_task_pool_create(1, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    tls_hs_ctx_t ctx = { .cli = cli, .fd = sp[0] };
    assert(slime_task_scope_spawn_fiber(scope, 0, "tls_hs", tls_connect_fiber, &ctx));
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    assert(atomic_load_explicit(&g_hook_calls, memory_order_relaxed) >= 1);
    assert(ctx.rc == SLIME_TLS_ERR_TIMEOUT && ctx.elapsed_ms < 250);
    /* Socket must stay O_NONBLOCK (never cleared to blocking). */
    assert((fcntl(sp[0], F_GETFL, 0) & O_NONBLOCK) != 0);

    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
    close(sp[0]);
    close(sp[1]);
    slime_tls_client_ctx_destroy(cli);
    puts("PASS s03_tls_coop");
    return 0;
}
#else
#include <stdio.h>
int main(void) {
    puts("SKIP s03_tls_coop (built without SLIME_USE_OPENSSL)");
    return 0;
}
#endif
