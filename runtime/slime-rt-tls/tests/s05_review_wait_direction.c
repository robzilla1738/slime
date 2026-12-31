#include "../slime_tls.c"
#include <assert.h>
#ifndef _WIN32
#include <unistd.h>
#endif

static int expected_socket;
static uint64_t deadline;
static short interest;
static int callbacks;

static int observe(int fd, short events, uint64_t until, short *result) {
    assert(fd == expected_socket && until == deadline && result == NULL);
    assert(events == interest);
    ++callbacks;
    return events == POLLIN ? -2 : 1;
}

int main(void) {
#ifdef _WIN32
    WSADATA data;
    assert(WSAStartup(MAKEWORD(2, 2), &data) == 0);
#endif
    int fd = (int)socket(AF_INET, SOCK_DGRAM, 0);
    assert(fd >= 0);
    struct sockaddr_in local = {0};
    local.sin_family = AF_INET;
    local.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    assert(bind(fd, (struct sockaddr *)&local, sizeof(local)) == 0);
    socklen_t size = sizeof(local);
    assert(getsockname(fd, (struct sockaddr *)&local, &size) == 0);
    expected_socket = fd;
    deadline = tls_deadline_from_ms(1000);
    slime_tls_set_wait_hook(observe);
    /* A hook timeout is final even when data is buffered. A write fallback
     * must instead poll for space on the very same socket. */
    assert(sendto(fd, "x", 1, 0, (struct sockaddr *)&local, size) == 1);
    interest = POLLIN;
    assert(tls_wait_io(fd, SSL_ERROR_WANT_READ, deadline) == -2);
    slime_tls_set_wait_hook(NULL);
    assert(tls_wait_io(fd, SSL_ERROR_WANT_READ, deadline) == 0);
    char byte = 0;
    assert(recv(fd, &byte, 1, 0) == 1 && byte == 'x');
    slime_tls_set_wait_hook(observe);
    interest = POLLOUT;
    assert(tls_wait_io(fd, SSL_ERROR_WANT_WRITE, deadline) == 0);
    slime_tls_set_wait_hook(NULL);
    assert(tls_wait_io(fd, SSL_ERROR_WANT_WRITE, 0) == -2);
    assert(callbacks == 2);
#ifdef _WIN32
    closesocket(fd);
    WSACleanup();
#else
    close(fd);
#endif
    return 0;
}
