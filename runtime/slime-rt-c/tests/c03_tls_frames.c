/* C03 proof-first test: slime_frame_push/restore must be thread-local so
 * concurrent threads never race or corrupt each other's call depth.
 */
#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>

#include "../slime_rt.h"

typedef struct ThreadArg {
    uint32_t id;
    int bad;
} ThreadArg;

static void *worker(void *p) {
    ThreadArg *arg = (ThreadArg *)p;
    for (int iter = 0; iter < 50000; iter++) {
        uint32_t saved[8];
        for (uint32_t d = 0; d < 8; d++) {
            saved[d] = slime_frame_push(arg->id * 100u + d);
            if (saved[d] != d) {
                arg->bad = 1;
            }
            slime_frame_set_site(saved[d], iter);
        }
        for (int d = 7; d >= 0; d--) {
            slime_frame_restore(saved[d]);
        }
    }
    return NULL;
}

int main(void) {
    pthread_t t[4];
    ThreadArg args[4];
    for (uint32_t i = 0; i < 4; i++) {
        args[i].id = i + 1;
        args[i].bad = 0;
        assert(pthread_create(&t[i], NULL, worker, &args[i]) == 0);
    }
    int any_bad = 0;
    for (int i = 0; i < 4; i++) {
        assert(pthread_join(t[i], NULL) == 0);
        any_bad |= args[i].bad;
    }
    if (any_bad) {
        puts("FAIL proof_thread_local_frame_depth: depth corrupted across threads");
        return 1;
    }
    puts("PASS proof_thread_local_frame_depth");
    return 0;
}
