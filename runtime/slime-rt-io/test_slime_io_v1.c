/* C11 conformance test for slime_io_v1.c (rooted Fs/Clock) and slime_net_v1.c (TCP Net). */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_io_v1.h"

#include <assert.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

typedef struct {
    slime_net_v1_t *net;
    uint64_t listener;
    uint64_t srv;
    uint64_t cli;
    int iters;
} wait_ctx_t;

static void *concurrent_wait_worker(void *arg) {
    wait_ctx_t *ctx = (wait_ctx_t *)arg;
    for (int i = 0; i < ctx->iters; i++) {
        uint8_t byte = (uint8_t)(i & 0xff);
        size_t nw = 0, nr = 0;
        uint64_t dl = slime_io_v1_clock_deadline_after_ns(slime_io_v1_clock_now_ns(), 2000000000ULL);
        assert(slime_net_v1_tcp_write(ctx->net, ctx->cli, &byte, 1, dl, &nw) == SLIME_IO_OK && nw == 1);
        uint32_t kind = 0;
        uint64_t stream_out = 0;
        uint64_t ready_idx[2] = {0};
        size_t ready_n = 0;
        slime_io_err_t rc = slime_net_v1_wait(
            ctx->net, ctx->listener, &ctx->srv, 1, NULL, dl,
            &kind, &stream_out, ready_idx, 2, &ready_n, NULL);
        assert(rc == SLIME_IO_OK && kind == SLIME_WAIT_READY && ready_n == 1 && ready_idx[0] == 0);
        uint8_t got = 0;
        assert(slime_net_v1_tcp_read(ctx->net, ctx->srv, &got, 1, dl, &nr) == SLIME_IO_OK && nr == 1 && got == byte);
        /* Also exercise concurrent timeout path (exercises wait_prio/cur_seen_gen overlap if unguarded). */
        uint64_t short_dl = slime_io_v1_clock_deadline_after_ns(slime_io_v1_clock_now_ns(), 1000000ULL);
        rc = slime_net_v1_wait(
            ctx->net, ctx->listener, &ctx->srv, 1, NULL, short_dl,
            &kind, &stream_out, ready_idx, 2, &ready_n, NULL);
        assert(rc == SLIME_IO_OK && kind == SLIME_WAIT_TIME_UP);
    }
    return NULL;
}

int main(void) {
    /* 1. Denied ambient Fs/Net by default */
    slime_io_v1_fs_t *denied_fs = NULL;
    assert(slime_io_v1_fs_create_denied(&denied_fs) == SLIME_IO_OK);
    uint64_t h = 0;
    assert(slime_io_v1_fs_open(denied_fs, "a.txt", SLIME_FS_OPEN_READ, &h) == SLIME_IO_ERR_PERMISSION_DENIED);
    slime_io_v1_fs_destroy(denied_fs);

    slime_net_v1_t *denied_net = NULL;
    assert(slime_net_v1_create_denied(&denied_net) == SLIME_IO_OK);
    uint64_t lid = 0;
    slime_sockaddr_t laddr = { {127, 0, 0, 1}, 0 }, bound = { {0, 0, 0, 0}, 0 };
    assert(slime_net_v1_tcp_listen(denied_net, laddr, &lid, &bound) == SLIME_IO_ERR_PERMISSION_DENIED);
    slime_net_v1_destroy(denied_net);

    /* 2. Rooted Fs: blocks '..', absolute paths, symlink escapes; gen handles; sync_dir */
    char root_tmpl[] = "/tmp/slime_io_v1_root_XXXXXX";
    char out_tmpl[] = "/tmp/slime_io_v1_out_XXXXXX";
    char *root = mkdtemp(root_tmpl);
    char *outside = mkdtemp(out_tmpl);
    assert(root && outside);

    char secret_path[256], link_path[256];
    snprintf(secret_path, sizeof(secret_path), "%s/secret.txt", outside);
    snprintf(link_path, sizeof(link_path), "%s/evil_link", root);
    FILE *sf = fopen(secret_path, "wb");
    assert(sf);
    fwrite("secret", 1, 6, sf);
    fclose(sf);
    assert(symlink(secret_path, link_path) == 0);

    slime_io_v1_fs_t *fs = NULL;
    assert(slime_io_v1_fs_create_rooted(root, 0, 4, &fs) == SLIME_IO_OK);
    assert(slime_io_v1_fs_open(fs, "../escape", SLIME_FS_OPEN_READ, &h) == SLIME_IO_ERR_PATH_ESCAPE);
    assert(slime_io_v1_fs_open(fs, "/etc/passwd", SLIME_FS_OPEN_READ, &h) == SLIME_IO_ERR_PATH_ESCAPE);
    assert(slime_io_v1_fs_open(fs, "evil_link", SLIME_FS_OPEN_READ, &h) == SLIME_IO_ERR_PATH_ESCAPE);

    assert(slime_io_v1_fs_mkdir_all(fs, "sub") == SLIME_IO_OK);
    uint64_t fh1 = 0, fh2 = 0;
    assert(slime_io_v1_fs_open(fs, "sub/tmp.bin", SLIME_FS_OPEN_READ | SLIME_FS_OPEN_WRITE | SLIME_FS_OPEN_CREATE | SLIME_FS_OPEN_TRUNCATE, &fh1) == SLIME_IO_OK);
    assert(slime_handle_valid(fh1) && slime_handle_slot(fh1) >= 1 && slime_handle_gen(fh1) == 1);
    const char *msg = "rooted-durable";
    size_t nw = 0, nr = 0;
    assert(slime_io_v1_fs_file_write(fs, fh1, (const uint8_t *)msg, strlen(msg), &nw) == SLIME_IO_OK && nw == strlen(msg));
    assert(slime_io_v1_fs_file_sync(fs, fh1) == SLIME_IO_OK);
    assert(slime_io_v1_fs_file_close(fs, fh1) == SLIME_IO_OK);
    assert(slime_io_v1_fs_file_close(fs, fh1) == SLIME_IO_ERR_STALE_HANDLE);
    assert(slime_io_v1_fs_rename(fs, "sub/tmp.bin", "sub/final.bin") == SLIME_IO_OK);
    assert(slime_io_v1_fs_sync_dir(fs, "sub") == SLIME_IO_OK);

    assert(slime_io_v1_fs_open(fs, "sub/final.bin", SLIME_FS_OPEN_READ, &fh2) == SLIME_IO_OK);
    assert(slime_handle_slot(fh2) == slime_handle_slot(fh1) && slime_handle_gen(fh2) == 2);
    uint8_t rbuf[64];
    assert(slime_io_v1_fs_file_read(fs, fh2, rbuf, sizeof(rbuf), &nr) == SLIME_IO_OK && nr == strlen(msg));
    assert(memcmp(rbuf, msg, nr) == 0);
    assert(slime_io_v1_fs_file_close(fs, fh2) == SLIME_IO_OK);
    assert(slime_io_v1_fs_live_handles(fs) == 0);

    (void)slime_io_v1_fs_remove(fs, "sub/final.bin");
    (void)slime_io_v1_fs_remove(fs, "sub");
    slime_io_v1_fs_destroy(fs);
    unlink(link_path);
    unlink(secret_path);
    rmdir(root);
    rmdir(outside);

    /* 3. Net v1: loopback grant, port 0, poll_ready, shutdown_write, hard RST, conn limit */
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(4, &net) == SLIME_IO_OK);
    slime_sockaddr_t ext = { {192, 0, 2, 1}, 80 };
    assert(slime_net_v1_tcp_listen(net, ext, &lid, &bound) == SLIME_IO_ERR_PERMISSION_DENIED);
    uint64_t now = slime_io_v1_clock_now_ns();
    uint64_t dl = slime_io_v1_clock_deadline_after_ns(now, 2000000000ULL);
    assert(!slime_io_v1_clock_is_expired(now, dl));

    assert(slime_net_v1_tcp_listen(net, laddr, &lid, &bound) == SLIME_IO_OK && bound.port != 0);
    slime_sockaddr_t queried = { {0, 0, 0, 0}, 0 };
    assert(slime_net_v1_tcp_local_addr(net, lid, &queried) == SLIME_IO_OK && queried.port == bound.port);

    uint64_t cli = 0, srv = 0;
    assert(slime_net_v1_tcp_connect(net, bound, dl, &cli) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_accept(net, lid, dl, &srv, NULL) == SLIME_IO_OK);

    assert(slime_net_v1_tcp_write(net, cli, (const uint8_t *)"hi", 2, dl, &nw) == SLIME_IO_OK && nw == 2);
    assert(slime_net_v1_tcp_shutdown_write(net, cli) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_write(net, cli, (const uint8_t *)"no", 2, dl, &nw) == SLIME_IO_ERR_CLOSED);

    uint32_t ev = 0;
    assert(slime_net_v1_tcp_poll_ready(net, srv, SLIME_READY_READ, dl, &ev) == SLIME_IO_OK && (ev & SLIME_READY_READ));
    assert(slime_net_v1_tcp_read(net, srv, rbuf, sizeof(rbuf), dl, &nr) == SLIME_IO_OK && nr == 2 && memcmp(rbuf, "hi", 2) == 0);
    assert(slime_net_v1_tcp_read(net, srv, rbuf, sizeof(rbuf), dl, &nr) == SLIME_IO_OK && nr == 0);
    /* Reverse direction still works after client half-close */
    assert(slime_net_v1_tcp_write(net, srv, (const uint8_t *)"ok", 2, dl, &nw) == SLIME_IO_OK && nw == 2);
    assert(slime_net_v1_tcp_read(net, cli, rbuf, sizeof(rbuf), dl, &nr) == SLIME_IO_OK && nr == 2 && memcmp(rbuf, "ok", 2) == 0);

    /* Real poll(2) write-readiness + backpressure test: fill send buffer until WOULD_BLOCK,
     * then confirm poll_ready(SLIME_READY_WRITE, short_dl) times out rather than lying. */
    uint8_t chunk[8192];
    memset(chunk, 0x5a, sizeof(chunk));
    int hit_wb = 0;
    for (int i = 0; i < 4096; i++) {
        size_t sent = 0;
        slime_io_err_t we = slime_net_v1_tcp_write(net, srv, chunk, sizeof(chunk), 0, &sent);
        if (we == SLIME_IO_ERR_WOULD_BLOCK) { hit_wb = 1; break; }
        assert(we == SLIME_IO_OK);
    }
    assert(hit_wb == 1);
    uint64_t short_dl = slime_io_v1_clock_deadline_after_ns(slime_io_v1_clock_now_ns(), 20000000ULL);
    uint32_t wev = 0;
    assert(slime_net_v1_tcp_poll_ready(net, srv, SLIME_READY_WRITE, short_dl, &wev) == SLIME_IO_ERR_TIMED_OUT);
    printf("[c11] slime_net_v1 real poll(2) write backpressure timeout: PASS\n");

    /* Hard TCP RST via SO_LINGER {1,0} */
    assert(slime_net_v1_tcp_reset(net, cli) == SLIME_IO_OK);
    slime_io_err_t rst_err = slime_net_v1_tcp_read(net, srv, rbuf, sizeof(rbuf), dl, &nr);
    assert(rst_err == SLIME_IO_ERR_CONN_RESET || nr == 0);
    assert(slime_net_v1_tcp_close(net, srv) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_close(net, srv) == SLIME_IO_ERR_STALE_HANDLE);

    /* Connection limit (max_conns = 4) */
    uint64_t extras[4] = {0};
    for (int i = 0; i < 4; i++) assert(slime_net_v1_tcp_connect(net, bound, dl, &extras[i]) == SLIME_IO_OK);
    uint64_t extra5 = 0;
    assert(slime_net_v1_tcp_connect(net, bound, dl, &extra5) == SLIME_IO_ERR_LIMIT_EXCEEDED);
    for (int i = 0; i < 4; i++) assert(slime_net_v1_tcp_close(net, extras[i]) == SLIME_IO_OK);

    assert(slime_net_v1_listener_close(net, lid) == SLIME_IO_OK);
    assert(slime_net_v1_live_listeners(net) == 0 && slime_net_v1_live_streams(net) == 0);
    slime_net_v1_destroy(net);

    /* 4. Concurrent slime_net_v1_wait stress (2 threads sharing one slime_net_v1_t). */
    slime_net_v1_t *cnet = NULL;
    assert(slime_net_v1_create_loopback(8, &cnet) == SLIME_IO_OK);
    uint64_t lid_a = 0, lid_b = 0;
    slime_sockaddr_t ba = { {0, 0, 0, 0}, 0 }, bb = { {0, 0, 0, 0}, 0 };
    uint64_t cdl = slime_io_v1_clock_deadline_after_ns(slime_io_v1_clock_now_ns(), 5000000000ULL);
    assert(slime_net_v1_tcp_listen(cnet, laddr, &lid_a, &ba) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_listen(cnet, laddr, &lid_b, &bb) == SLIME_IO_OK);
    uint64_t cli_a = 0, srv_a = 0, cli_b = 0, srv_b = 0;
    assert(slime_net_v1_tcp_connect(cnet, ba, cdl, &cli_a) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_accept(cnet, lid_a, cdl, &srv_a, NULL) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_connect(cnet, bb, cdl, &cli_b) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_accept(cnet, lid_b, cdl, &srv_b, NULL) == SLIME_IO_OK);
    wait_ctx_t ctx_a = { cnet, lid_a, srv_a, cli_a, 200 };
    wait_ctx_t ctx_b = { cnet, lid_b, srv_b, cli_b, 200 };
    pthread_t ta, tb;
    assert(pthread_create(&ta, NULL, concurrent_wait_worker, &ctx_a) == 0);
    assert(pthread_create(&tb, NULL, concurrent_wait_worker, &ctx_b) == 0);
    assert(pthread_join(ta, NULL) == 0);
    assert(pthread_join(tb, NULL) == 0);
    assert(slime_net_v1_tcp_close(cnet, cli_a) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_close(cnet, srv_a) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_close(cnet, cli_b) == SLIME_IO_OK);
    assert(slime_net_v1_tcp_close(cnet, srv_b) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(cnet, lid_a) == SLIME_IO_OK);
    assert(slime_net_v1_listener_close(cnet, lid_b) == SLIME_IO_OK);
    assert(slime_net_v1_live_listeners(cnet) == 0 && slime_net_v1_live_streams(cnet) == 0);
    slime_net_v1_destroy(cnet);
    printf("[c11] slime_net_v1 concurrent 2-thread wait stress: PASS\n");

    printf("ALL runtime/slime-rt-io v1 conformance tests passed.\n");
    return 0;
}
