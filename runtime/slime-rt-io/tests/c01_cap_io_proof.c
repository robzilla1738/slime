/* C01 PR-2b proof test covering previously contract-only slime-rt-io exports
 * across clock, fs, io_v1, net, net_v1, and process (excluding http/ws which
 * link libslime_net_ffi.a and live in c01_cap_http_ws_proof.c). */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "../slime_io.h"
#include "../slime_io_v1.h"

#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

extern uint64_t slime_cap_clock_now_ns(void);
extern float slime_cap_clock_delta_secs(void);
extern uint64_t slime_cap_clock_sleep_until_ns(uint64_t deadline_ns);
extern uint64_t slime_cap_clock_poll_ready_timers(void);
extern uint64_t slime_cap_clock_deadline_after_ns(uint64_t duration_ns);
extern uint8_t slime_cap_clock_is_expired(uint64_t deadline_ns);

extern uint32_t slime_cap_fs_open(const uint8_t *path, uint64_t len, uint32_t mode, uint64_t *out_h);
extern uint32_t slime_cap_fs_file_read(uint64_t h, uint8_t *buf, uint64_t cap, uint64_t *out_n);
extern uint32_t slime_cap_fs_file_write(uint64_t h, const uint8_t *buf, uint64_t len, uint64_t *out_n);
extern uint32_t slime_cap_fs_file_sync(uint64_t h);
extern uint32_t slime_cap_fs_file_close(uint64_t h);
extern uint32_t slime_cap_fs_rename(const uint8_t *from, uint64_t flen, const uint8_t *to, uint64_t tlen);
extern uint32_t slime_cap_fs_sync_dir(const uint8_t *path, uint64_t len);
extern uint32_t slime_cap_fs_remove(const uint8_t *path, uint64_t len);
extern uint32_t slime_cap_fs_mkdir_all(const uint8_t *path, uint64_t len);
extern uint32_t slime_cap_fs_read_dir(const uint8_t *path, uint64_t len, char ***out_names, uint64_t *out_count);
extern void slime_cap_fs_free_names(char **names, uint64_t count);
extern uint32_t slime_cap_fs_exists(const uint8_t *path, uint64_t len, uint32_t *out);
extern uint32_t slime_cap_fs_write_atomic(const uint8_t *path, uint64_t len, const uint8_t *data, uint64_t size);
extern void slime_cap_fs_free_buf(uint8_t *data);
extern uint32_t slime_cap_fs_read_bytes(const uint8_t *path, uint64_t len, uint8_t **out, uint64_t *out_len);

extern uint32_t slime_cap_net_tcp_listen_addr(const uint8_t *addr, uint64_t len, uint64_t *out_h);
extern uint32_t slime_cap_net_tcplistener_local_addr(uint64_t h, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcplistener_accept(uint64_t h, uint64_t dl, uint64_t *out_stream, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcplistener_close(uint64_t h);
extern uint32_t slime_cap_net_tcp_connect(uint32_t ip_be, uint32_t port, uint64_t dl, uint64_t *out_h);
extern uint32_t slime_cap_net_tcpstream_poll_ready(uint64_t h, uint32_t interest, uint64_t dl, uint32_t *out_events);
extern uint32_t slime_cap_net_tcpstream_shutdown_write(uint64_t h);
extern uint32_t slime_cap_net_tcpstream_close(uint64_t h);
extern int slime_cap_net_internal_stream_fd(uint64_t h);
extern int slime_net_v1_internal_stream_fd(slime_net_v1_t *net, uint64_t stream);
extern uint32_t slime_cap_net_wait(
    uint64_t listener, const uint64_t *conns, uint64_t conn_count,
    void *chan, int (*chan_wake_fd)(void *), void (*chan_wake_arm)(void *),
    void (*chan_wake_disarm)(void *), int (*chan_try_recv)(void *, void *),
    uint64_t deadline_ns, uint32_t *out_kind, uint64_t *out_stream,
    uint64_t *out_ready_indices, uint64_t ready_cap, uint64_t *out_ready_count, void *out_msg);

extern void slime_cap_process_init(int argc, char **argv);
extern uint32_t slime_cap_process_arg_count(void);
extern uint32_t slime_cap_process_arg(uint32_t idx, const uint8_t **out_ptr, uint64_t *out_len);
extern uint32_t slime_cap_process_env(const uint8_t *name, uint64_t len, const uint8_t **out_ptr, uint64_t *out_len);
extern uint32_t slime_cap_process_stdin_readline(uint8_t **out_ptr, uint64_t *out_len);
extern uint32_t slime_cap_process_current_dir(uint8_t **out_ptr, uint64_t *out_len);
extern void slime_cap_process_free_buf(uint8_t *buf);
extern uint32_t slime_cap_process_read_bytes(uint64_t limit, uint8_t **data, uint64_t *len);
extern uint32_t slime_cap_process_flush(void);

static void test_clock_exports(void) {
    assert(slime_cap_clock_delta_secs() == 0.0f);
    assert(slime_cap_clock_delta_secs() >= 0.0f);
    uint64_t now = slime_cap_clock_now_ns();
    assert(slime_cap_clock_deadline_after_ns(UINT64_MAX) == UINT64_MAX);
    uint64_t dl = slime_cap_clock_deadline_after_ns(1000000ULL);
    assert(dl >= now);
    assert(slime_cap_clock_is_expired(UINT64_MAX) == 0u);
    assert(slime_cap_clock_is_expired(0u) == 1u);
    uint64_t id1 = slime_cap_clock_sleep_until_ns(0u);
    uint64_t id2 = slime_cap_clock_sleep_until_ns(UINT64_MAX);
    assert(id2 > id1);
    assert(slime_cap_clock_poll_ready_timers() >= 1u);
}

static void test_fs_and_io_v1_exports(void) {
    char root[128];
    snprintf(root, sizeof(root), "/tmp/c01_cap_fs_%d", (int)getpid());
    mkdir(root, 0700);
    assert(setenv("SLIME_GRANT_FS_ROOT", root, 1) == 0);
    unsetenv("SLIME_GRANT_FS_RO");

    /* Direct io_v1 checks: write_atomic, stat, read_dir + escape rejection. */
    slime_io_v1_fs_t *fs = NULL;
    assert(slime_io_v1_fs_create_rooted(root, 0, 16, &fs) == SLIME_IO_OK);
    const uint8_t body[] = "atomic-v1";
    assert(slime_io_v1_fs_write_atomic(fs, "../escape", body, 9) == SLIME_IO_ERR_PATH_ESCAPE);
    assert(slime_io_v1_fs_write_atomic(fs, "v1.txt", body, 9) == SLIME_IO_OK);
    slime_fs_meta_t meta;
    assert(slime_io_v1_fs_stat(fs, "v1.txt", &meta) == SLIME_IO_OK && meta.size == 9u);
    assert(slime_io_v1_fs_stat(fs, "missing.txt", &meta) == SLIME_IO_ERR_NOT_FOUND);
    char **names = NULL;
    size_t nnames = 0;
    assert(slime_io_v1_fs_read_dir(fs, ".", &names, &nnames) == SLIME_IO_OK && nnames >= 1u);
    slime_cap_fs_free_names(names, (uint64_t)nnames);
    slime_io_v1_fs_destroy(fs);

    /* slime_cap_fs_* checks (all 13 previously contract-only rows). */
    const char *dir = "sub/nested";
    assert(slime_cap_fs_mkdir_all((const uint8_t *)dir, strlen(dir)) == SLIME_IO_OK);
    assert(slime_cap_fs_sync_dir((const uint8_t *)dir, strlen(dir)) == SLIME_IO_OK);
    const char *p1 = "sub/nested/a.txt";
    const char *p2 = "sub/nested/b.txt";
    uint64_t fh = 0, n = 0;
    assert(slime_cap_fs_open((const uint8_t *)p1, strlen(p1),
                             SLIME_FS_OPEN_READ | SLIME_FS_OPEN_WRITE | SLIME_FS_OPEN_CREATE | SLIME_FS_OPEN_TRUNCATE,
                             &fh) == SLIME_IO_OK);
    assert(slime_cap_fs_file_write(fh, (const uint8_t *)"hello", 5, &n) == SLIME_IO_OK && n == 5u);
    assert(slime_cap_fs_file_sync(fh) == SLIME_IO_OK);
    assert(slime_cap_fs_file_close(fh) == SLIME_IO_OK);
    assert(slime_cap_fs_file_read(0xDEADBEEFULL, (uint8_t *)&n, 1, &n) == SLIME_IO_ERR_STALE_HANDLE);

    assert(slime_cap_fs_open((const uint8_t *)p1, strlen(p1), SLIME_FS_OPEN_READ, &fh) == SLIME_IO_OK);
    uint8_t rbuf[16];
    assert(slime_cap_fs_file_read(fh, rbuf, sizeof(rbuf), &n) == SLIME_IO_OK && n == 5u && memcmp(rbuf, "hello", 5) == 0);
    assert(slime_cap_fs_file_close(fh) == SLIME_IO_OK);

    assert(slime_cap_fs_rename((const uint8_t *)p1, strlen(p1), (const uint8_t *)p2, strlen(p2)) == SLIME_IO_OK);
    uint32_t exists = 0;
    assert(slime_cap_fs_exists((const uint8_t *)p1, strlen(p1), &exists) == SLIME_IO_OK && exists == 0u);
    assert(slime_cap_fs_exists((const uint8_t *)p2, strlen(p2), &exists) == SLIME_IO_OK && exists == 1u);

    uint8_t *loaded = NULL;
    uint64_t llen = 0;
    assert(slime_cap_fs_read_bytes((const uint8_t *)p2, strlen(p2), &loaded, &llen) == SLIME_IO_OK);
    assert(llen == 5u && memcmp(loaded, "hello", 5) == 0);
    slime_cap_fs_free_buf(loaded);
    slime_cap_fs_free_buf(NULL);

    assert(slime_cap_fs_write_atomic((const uint8_t *)p2, strlen(p2), (const uint8_t *)"xyz", 3) == SLIME_IO_OK);
    assert(slime_cap_fs_read_bytes((const uint8_t *)p2, strlen(p2), &loaded, &llen) == SLIME_IO_OK);
    assert(llen == 3u && memcmp(loaded, "xyz", 3) == 0);
    slime_cap_fs_free_buf(loaded);

    char **dnames = NULL;
    uint64_t dcnt = 0;
    assert(slime_cap_fs_read_dir((const uint8_t *)dir, strlen(dir), &dnames, &dcnt) == SLIME_IO_OK && dcnt == 1u);
    slime_cap_fs_free_names(dnames, dcnt);
    slime_cap_fs_free_names(NULL, 0);

    assert(slime_cap_fs_remove((const uint8_t *)p2, strlen(p2)) == SLIME_IO_OK);
    assert(slime_cap_fs_remove((const uint8_t *)"sub/nested", 10) == SLIME_IO_OK);
    assert(slime_cap_fs_remove((const uint8_t *)"sub", 3) == SLIME_IO_OK);
    assert(slime_cap_fs_remove((const uint8_t *)"v1.txt", 6) == SLIME_IO_OK);
    rmdir(root);
}

static void test_net_and_net_v1_exports(void) {
    assert(setenv("SLIME_GRANT_NET", "loopback", 1) == 0);

    /* Direct slime_net_v1_tcp_listen_addr + internal_stream_fd. */
    slime_net_v1_t *net = NULL;
    assert(slime_net_v1_create_loopback(16, &net) == SLIME_IO_OK);
    uint64_t lst = 0;
    slime_sockaddr_t bound;
    memset(&bound, 0, sizeof(bound));
    assert(slime_net_v1_tcp_listen_addr(net, "127.0.0.1:0", 11, &lst, &bound) == SLIME_IO_OK);
    assert(bound.port != 0u);
    assert(slime_net_v1_internal_stream_fd(net, 0xDEADBEEFULL) < 0);
    assert(slime_net_v1_listener_close(net, lst) == SLIME_IO_OK);
    slime_net_v1_destroy(net);

    /* slime_cap_net_* wrappers. */
    uint64_t clst = 0;
    assert(slime_cap_net_tcp_listen_addr((const uint8_t *)"127.0.0.1:0", 11, &clst) == SLIME_IO_OK);
    uint32_t addr[2] = { 0, 0 };
    assert(slime_cap_net_tcplistener_local_addr(clst, addr) == SLIME_IO_OK && addr[1] != 0u);

    uint64_t cli = 0, srv = 0;
    uint32_t ip_be = addr[0];
    assert(slime_cap_net_tcp_connect(ip_be, addr[1], UINT64_MAX, &cli) == SLIME_IO_OK);
    uint32_t peer[2] = { 0, 0 };
    assert(slime_cap_net_tcplistener_accept(clst, slime_cap_clock_deadline_after_ns(2000000000ULL), &srv, peer) == SLIME_IO_OK);
    assert(slime_cap_net_internal_stream_fd(cli) >= 0);
    assert(slime_cap_net_internal_stream_fd(0xDEADBEEFULL) < 0);

    uint32_t ev = 0;
    assert(slime_cap_net_tcpstream_poll_ready(cli, SLIME_READY_WRITE, slime_cap_clock_deadline_after_ns(1000000000ULL), &ev) == SLIME_IO_OK);
    assert((ev & SLIME_READY_WRITE) != 0u);
    assert(slime_cap_net_tcpstream_shutdown_write(cli) == SLIME_IO_OK);
    assert(slime_cap_net_tcpstream_shutdown_write(0xDEADBEEFULL) == SLIME_IO_ERR_STALE_HANDLE);

    uint32_t kind = 99u;
    uint64_t out_s = 0, ready_idx[2] = { 0, 0 }, rcnt = 0;
    assert(slime_cap_net_wait(clst, &srv, 1, NULL, NULL, NULL, NULL, NULL,
                              slime_cap_clock_deadline_after_ns(1000000000ULL),
                              &kind, &out_s, ready_idx, 2, &rcnt, NULL) == SLIME_IO_OK);
    assert(kind == SLIME_WAIT_READY && rcnt >= 1u);

    assert(slime_cap_net_tcpstream_close(cli) == SLIME_IO_OK);
    assert(slime_cap_net_tcpstream_close(srv) == SLIME_IO_OK);
    assert(slime_cap_net_tcplistener_close(clst) == SLIME_IO_OK);
}

static void test_process_exports(void) {
    char a0[] = "c01_prog";
    char a1[] = "--flag";
    char *argv[] = { a0, a1, NULL };
    slime_cap_process_init(2, argv);
    assert(slime_cap_process_arg_count() == 2u);
    const uint8_t *p = NULL;
    uint64_t n = 0;
    assert(slime_cap_process_arg(1u, &p, &n) == SLIME_IO_OK && n == 6u && memcmp(p, "--flag", 6) == 0);
    assert(slime_cap_process_arg(9u, &p, &n) != SLIME_IO_OK);

    assert(setenv("C01_TEST_ENV", "val123", 1) == 0);
    assert(slime_cap_process_env((const uint8_t *)"C01_TEST_ENV", 12, &p, &n) == SLIME_IO_OK && n == 6u && memcmp(p, "val123", 6) == 0);
    assert(slime_cap_process_env((const uint8_t *)"C01_NO_SUCH_ENV", 15, &p, &n) != SLIME_IO_OK);
    unsetenv("C01_TEST_ENV");

    uint8_t *cwd = NULL;
    uint64_t cwd_len = 0;
    assert(slime_cap_process_current_dir(&cwd, &cwd_len) == SLIME_IO_OK && cwd && cwd_len > 0u);
    slime_cap_process_free_buf(cwd);
    slime_cap_process_free_buf(NULL);

    /* Redirect stdin from an empty pipe so stdin_readline & read_bytes return EOF deterministically. */
    int saved_in = dup(STDIN_FILENO);
    int pfd[2];
    assert(saved_in >= 0 && pipe(pfd) == 0);
    assert(write(pfd[1], "hi\n", 3) == 3);
    close(pfd[1]);
    assert(dup2(pfd[0], STDIN_FILENO) == STDIN_FILENO);
    close(pfd[0]);
    uint8_t *line = NULL;
    uint64_t llen = 0;
    assert(slime_cap_process_stdin_readline(&line, &llen) == SLIME_IO_OK && llen == 2u && memcmp(line, "hi", 2) == 0);
    slime_cap_process_free_buf(line);
    uint8_t *raw = NULL;
    uint64_t rlen = 0;
    assert(slime_cap_process_read_bytes(16u, &raw, &rlen) == SLIME_IO_OK && rlen == 0u);
    slime_cap_process_free_buf(raw);
    assert(dup2(saved_in, STDIN_FILENO) == STDIN_FILENO);
    close(saved_in);
    assert(slime_cap_process_flush() == SLIME_IO_OK);
}

int main(void) {
    test_clock_exports();
    test_fs_and_io_v1_exports();
    test_net_and_net_v1_exports();
    test_process_exports();
    printf("ALL c01_cap_io_proof checks passed.\n");
    return 0;
}
