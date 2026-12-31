/* The task-aware transport must wait for both kinds of nonblocking OpenSSL
 * progress, even when the caller is outside a scheduler worker. */
#include "../slime_tls.c"
#include <assert.h>
#ifndef _WIN32
#include <unistd.h>
#endif

static short observed;
static int wait_hook(int fd, short events, uint64_t deadline, short *revents) {
    assert(fd >= 0 && deadline != 0 && revents == NULL);
    observed = events;
    return 1; /* No worker. Use the real socket readiness wait. */
}

int main(void) {
#ifdef _WIN32
    WSADATA data;
    assert(WSAStartup(MAKEWORD(2, 2), &data) == 0);
#endif
    int fd = (int)socket(AF_INET, SOCK_DGRAM, 0);
    assert(fd >= 0);
    struct sockaddr_in addr = {0};
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    assert(bind(fd, (struct sockaddr *)&addr, sizeof(addr)) == 0);

    assert(tls_now_ns() > 0);
    slime_tls_set_wait_hook(wait_hook);
    assert(tls_wait_io(fd, SSL_ERROR_WANT_WRITE, tls_deadline_from_ms(1000)) == 0);
    assert(observed == POLLOUT);
    uint64_t deadline = tls_deadline_from_ms(10);
    assert(tls_wait_io(fd, SSL_ERROR_WANT_READ, deadline) == -2);
    assert(observed == POLLIN && tls_now_ns() >= deadline);
    assert(slime_tls_conn_poll_ready(NULL, 1, 0, NULL) == SLIME_TLS_ERR_INVAL);
    slime_tls_set_wait_hook(NULL);
#ifdef _WIN32
    assert(closesocket(fd) == 0);
    assert(WSACleanup() == 0);
#else
    assert(close(fd) == 0);
#endif
    return 0;
}
