/* A fixed worker count isolates runtime work from the compiler's pool sizing.
 * Socket creation and shutdown are outside the timed regions. */
#include "slime_tasks.h"
#include <assert.h>
#include <poll.h>
#include <stdio.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

enum { READERS = 4096, WORKERS = 4 };

typedef struct {
    int sockets[2];
    uint64_t deadline;
    unsigned char token;
    int received;
} reader_t;

static slime_task_poll_t receive(slime_task_frame_t *frame, void *arg) {
    (void)frame;
    reader_t *r = arg;
    short ready = 0;
    int fd = r->sockets[0];
    assert(slime_task_wait_fd(fd, POLLIN, r->deadline, &ready) == 0);
    assert(ready & POLLIN);
    unsigned char byte;
    assert(read(fd, &byte, 1) == 1 && byte == r->token);
    r->received++;
    return SLIME_POLL_COMPLETED;
}

int main(void) {
    alarm(30);
    static reader_t readers[READERS];
    for (size_t i = 0; i < READERS; i++) {
        assert(socketpair(AF_UNIX, SOCK_STREAM, 0, readers[i].sockets) == 0);
        readers[i].token = (unsigned char)i;
    }
    slime_task_pool_t *pool = slime_task_pool_create(WORKERS, NULL, NULL);
    slime_task_scope_t *scope = slime_task_scope_create(pool);
    assert(pool && scope);

    uint64_t start = slime_monotonic_now_ns();
    for (size_t i = 0; i < READERS; i++) {
        readers[i].deadline = start + 20000000000ULL;
        assert(slime_task_scope_spawn_fiber(scope, 0, "reader", receive, &readers[i]));
    }
    const struct timespec pause = {0, 100000};
    while (slime_task_pool_parked_count(pool) != READERS) nanosleep(&pause, NULL);
    uint64_t parked = slime_monotonic_now_ns();
    /* An odd stride visits each socket once, out of registration order. */
    for (size_t i = 0; i < READERS; i++) {
        reader_t *r = &readers[(i * 7919) % READERS];
        assert(write(r->sockets[1], &r->token, 1) == 1);
    }
    assert(slime_task_scope_join_all(scope, NULL, NULL, NULL) == SLIME_SCOPE_OK);
    uint64_t joined = slime_monotonic_now_ns();

    for (size_t i = 0; i < READERS; i++) {
        assert(readers[i].received == 1);
        close(readers[i].sockets[0]);
        close(readers[i].sockets[1]);
    }
    printf("%d,%d,%.3f,%.3f,%.3f\n", READERS, WORKERS, (parked - start) / 1e6,
           (joined - parked) / 1e6, (joined - start) / 1e6);
    slime_task_scope_destroy(scope);
    slime_task_pool_destroy(pool);
}
