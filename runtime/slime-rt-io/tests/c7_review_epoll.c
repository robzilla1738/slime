/* Linux only. Link slime_io.c with -Wl,--wrap=epoll_wait,--wrap=clock_gettime.
 * Verify S06 timeout=0 fast-poll precedes blocking waits while EINTR retries
 * preserve deadlines and queued timer events. */
#define _POSIX_C_SOURCE 200809L
#include "../slime_io.h"
#include <assert.h>
#include <errno.h>
#include <limits.h>
#include <sys/epoll.h>
#include <time.h>

static long now_ns;
static unsigned calls;

int __real_clock_gettime(clockid_t, struct timespec *);
int __wrap_clock_gettime(clockid_t clock, struct timespec *out) {
    if (clock != CLOCK_MONOTONIC) return __real_clock_gettime(clock, out);
    *out = (struct timespec){.tv_nsec = now_ns};
    return 0;
}

int __wrap_epoll_wait(int fd, struct epoll_event *events, int cap, int ms) {
    (void)fd;
    const int expected[] = {0, 4, 3, 2, 1, 0, 0, INT_MAX};
    assert(calls < sizeof expected / sizeof *expected);
    assert(cap == 1 && ms == expected[calls]);
    ++calls;
    if (calls == 1 || calls == 7) {
        return 0;
    }
    if (calls <= 4) {
        now_ns += 1000000;
        errno = EINTR;
        return -1;
    }
    if (calls == 5) {
        now_ns += 1;
        events[0].data.u64 = 99;
        events[0].events = EPOLLIN | EPOLLOUT;
        return 1;
    }
    errno = calls == 6 ? EINTR : EBADF;
    return -1;
}

int main(void) {
    slime_io_t io;
    assert(slime_io_os_init(&io) == SLIME_IO_OK);
    uint64_t id = io.vt->clock_timer_add(io.ctx, 3000001);
    assert(id != 0);
    slime_reactor_event_t event;
    size_t n = 0;
    assert(io.vt->reactor_poll(io.ctx, 50, &event, 1, &n) == SLIME_IO_OK);
    assert(n == 1 && event.user_tag == 99);
    assert(event.events == (SLIME_EV_READ | SLIME_EV_WRITE));
    /* The fd filled the only slot. The timer must remain pending exactly once. */
    assert(io.vt->reactor_poll(io.ctx, 0, &event, 1, &n) == SLIME_IO_OK);
    assert(n == 1 && event.events == SLIME_EV_TIMER && event.user_tag == id);
    assert(io.vt->reactor_poll(io.ctx, UINT64_MAX, &event, 1, &n) != SLIME_IO_OK);
    assert(n == 0 && calls == 8);
    slime_io_destroy(&io);
    return 0;
}
