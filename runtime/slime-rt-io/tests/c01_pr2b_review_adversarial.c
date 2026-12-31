/* Independent blind adversarial review test for C01 PR-2b (41416186).
 * Probes fault/boundary paths across clock, fs, net, and process cap exports. */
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

extern uint64_t slime_cap_clock_deadline_after_ns(uint64_t duration_ns);
extern uint8_t slime_cap_clock_is_expired(uint64_t deadline_ns);
extern uint32_t slime_cap_fs_write_atomic(const uint8_t *path, uint64_t len, const uint8_t *data, uint64_t size);
extern uint32_t slime_cap_fs_read_bytes(const uint8_t *path, uint64_t len, uint8_t **out, uint64_t *out_len);
extern uint32_t slime_cap_fs_mkdir_all(const uint8_t *path, uint64_t len);
extern uint32_t slime_cap_fs_remove(const uint8_t *path, uint64_t len);
extern uint32_t slime_cap_net_tcp_listen_addr(const uint8_t *addr, uint64_t len, uint64_t *out_h);
extern uint32_t slime_cap_net_tcpstream_poll_ready(uint64_t h, uint32_t interest, uint64_t dl, uint32_t *out_events);
extern uint32_t slime_cap_net_tcplistener_local_addr(uint64_t h, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcplistener_close(uint64_t h);

int main(void) {
    /* Clock saturation guard. */
    assert(slime_cap_clock_deadline_after_ns(UINT64_MAX - 1u) == UINT64_MAX);
    assert(slime_cap_clock_is_expired(UINT64_MAX) == 0u);
    assert(slime_cap_clock_is_expired(0u) == 1u);

    /* FS escape, embedded NUL, and mkdir_all idempotency. */
    char root[128];
    snprintf(root, sizeof(root), "/tmp/c01_pr2b_rev_%d", (int)getpid());
    mkdir(root, 0700);
    assert(setenv("SLIME_GRANT_FS_ROOT", root, 1) == 0);
    unsetenv("SLIME_GRANT_FS_RO");
    const uint8_t esc[] = "../evil.txt";
    assert(slime_cap_fs_write_atomic(esc, sizeof(esc) - 1, (const uint8_t *)"x", 1) == SLIME_IO_ERR_PATH_ESCAPE);
    uint8_t *buf = NULL;
    uint64_t blen = 0;
    assert(slime_cap_fs_read_bytes(esc, sizeof(esc) - 1, &buf, &blen) == SLIME_IO_ERR_PATH_ESCAPE);
    const uint8_t nul[] = "a\0b.txt";
    assert(slime_cap_fs_write_atomic(nul, sizeof(nul) - 1, (const uint8_t *)"x", 1) != SLIME_IO_OK);
    const uint8_t d[] = "d1/d2";
    assert(slime_cap_fs_mkdir_all(d, sizeof(d) - 1) == SLIME_IO_OK);
    assert(slime_cap_fs_mkdir_all(d, sizeof(d) - 1) == SLIME_IO_OK);
    assert(slime_cap_fs_remove(d, sizeof(d) - 1) == SLIME_IO_OK);
    assert(slime_cap_fs_remove((const uint8_t *)"d1", 2) == SLIME_IO_OK);
    rmdir(root);

    /* Net invalid address and stale handle guards. */
    assert(setenv("SLIME_GRANT_NET", "loopback", 1) == 0);
    uint64_t h = 0;
    assert(slime_cap_net_tcp_listen_addr((const uint8_t *)"not-an-ip", 9, &h) != SLIME_IO_OK);
    assert(slime_cap_net_tcp_listen_addr((const uint8_t *)"0.0.0.0:0", 9, &h) == SLIME_IO_ERR_PERMISSION_DENIED);
    uint32_t ev = 0, addr[2] = { 0, 0 };
    assert(slime_cap_net_tcpstream_poll_ready(0xDEADBEEFULL, SLIME_READY_READ, 0, &ev) == SLIME_IO_ERR_STALE_HANDLE);
    assert(slime_cap_net_tcplistener_local_addr(0xDEADBEEFULL, addr) == SLIME_IO_ERR_STALE_HANDLE);
    assert(slime_cap_net_tcplistener_close(0xDEADBEEFULL) == SLIME_IO_ERR_STALE_HANDLE);

    puts("PASS c01_pr2b_review_adversarial");
    return 0;
}
