#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
/*
 * Generic C11 Clock capability bridge matching `contracts/v007_ops.toml`.
 * Pure POSIX monotonic (`CLOCK_MONOTONIC`) + wall clock (`gettimeofday`).
 * Zero dependencies on Fs, Net, Store, TLS, or Recorder.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include <pthread.h>
#include <stdint.h>
#include <sys/time.h>
#include <time.h>

static pthread_mutex_t s_clock_mu = PTHREAD_MUTEX_INITIALIZER;
static uint64_t s_last_ns = 0;

uint64_t slime_cap_clock_now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

uint64_t slime_cap_clock_unix_ms(void) {
    struct timeval tv;
    if (gettimeofday(&tv, NULL) != 0) return 0;
    return (uint64_t)tv.tv_sec * 1000ULL + (uint64_t)(tv.tv_usec / 1000);
}

float slime_cap_clock_delta_secs(void) {
    uint64_t now = slime_cap_clock_now_ns();
    pthread_mutex_lock(&s_clock_mu);
    uint64_t prev = s_last_ns;
    s_last_ns = now;
    pthread_mutex_unlock(&s_clock_mu);
    if (prev == 0 || now <= prev) return 0.0f;
    return (float)((double)(now - prev) * 1e-9);
}

static uint64_t s_next_timer = 1;
static uint64_t s_timers[256];
static uint64_t s_timer_ids[256];
static unsigned s_timer_count = 0;

uint64_t slime_cap_clock_sleep_until_ns(uint64_t deadline_ns) {
    pthread_mutex_lock(&s_clock_mu);
    uint64_t id = s_next_timer++;
    if (s_timer_count < 256u) {
        s_timers[s_timer_count] = deadline_ns;
        s_timer_ids[s_timer_count] = id;
        s_timer_count++;
    }
    pthread_mutex_unlock(&s_clock_mu);
    return id;
}

uint64_t slime_cap_clock_poll_ready_timers(void) {
    uint64_t now = slime_cap_clock_now_ns();
    uint64_t ready = 0;
    unsigned dst = 0;
    pthread_mutex_lock(&s_clock_mu);
    for (unsigned i = 0; i < s_timer_count; i++) {
        if (s_timers[i] <= now) {
            ready++;
        } else {
            s_timers[dst] = s_timers[i];
            s_timer_ids[dst] = s_timer_ids[i];
            dst++;
        }
    }
    s_timer_count = dst;
    pthread_mutex_unlock(&s_clock_mu);
    return ready;
}

uint64_t slime_cap_clock_deadline_after_ns(uint64_t duration_ns) {
    uint64_t now = slime_cap_clock_now_ns();
    return (duration_ns > UINT64_MAX - now) ? UINT64_MAX : (now + duration_ns);
}

uint8_t slime_cap_clock_is_expired(uint64_t deadline_ns) {
    uint64_t now = slime_cap_clock_now_ns();
    return (deadline_ns != UINT64_MAX && now >= deadline_ns) ? 1u : 0u;
}
