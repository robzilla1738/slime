/*
 * Strict C11 OS non-blocking + zero-syscall deterministic capability I/O runtime (T11 Phase A).
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_io.h"

#include <errno.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#else
#include <arpa/inet.h>
#include <dirent.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#if defined(__APPLE__) || defined(__FreeBSD__) || defined(__OpenBSD__) || defined(__NetBSD__)
#include <sys/event.h>
#define SLIME_USE_KQUEUE 1
#elif defined(__linux__)
#include <sys/epoll.h>
#include <sys/syscall.h>
#define SLIME_USE_EPOLL 1
#endif
#endif

/* --- Shared deterministic hashing & PRNG --- */

uint64_t slime_fnv1a64(const void *data, size_t len) {
    const uint8_t *p = (const uint8_t *)data;
    uint64_t h = 0xcbf29ce484222325ULL;
    for (size_t i = 0; i < len; i++) {
        h ^= (uint64_t)p[i];
        h *= 0x00000100000001b3ULL;
    }
    return h;
}

static uint64_t splitmix64(uint64_t *state) {
    *state += 0x9e3779b97f4a7c15ULL;
    uint64_t z = *state;
    z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ULL;
    z = (z ^ (z >> 27)) * 0x94d049bb133111ebULL;
    return z ^ (z >> 31);
}

static uint64_t rotl64(uint64_t x, unsigned k) {
    return (x << k) | (x >> (64u - k));
}

void slime_rng_seed(slime_rng_t *rng, uint64_t seed) {
    uint64_t st = seed;
    rng->s[0] = splitmix64(&st);
    rng->s[1] = splitmix64(&st);
    rng->s[2] = splitmix64(&st);
    rng->s[3] = splitmix64(&st);
}

uint64_t slime_rng_next_u64(slime_rng_t *rng) {
    uint64_t res = rotl64(rng->s[1] * 5ULL, 7u) * 9ULL;
    uint64_t t = rng->s[1] << 17;
    rng->s[2] ^= rng->s[0];
    rng->s[3] ^= rng->s[1];
    rng->s[1] ^= rng->s[2];
    rng->s[0] ^= rng->s[3];
    rng->s[2] ^= t;
    rng->s[3] = rotl64(rng->s[3], 45u);
    return res;
}

double slime_rng_next_f64(slime_rng_t *rng) {
    return (double)(slime_rng_next_u64(rng) >> 11) * (1.0 / 9007199254740992.0);
}

void slime_rng_fill_bytes(slime_rng_t *rng, uint8_t *dst, size_t len) {
    size_t i = 0;
    while (i < len) {
        uint64_t w = slime_rng_next_u64(rng);
        for (int b = 0; b < 8 && i < len; b++) {
            dst[i++] = (uint8_t)(w >> (b * 8));
        }
    }
}

void slime_io_free_buf(uint8_t *buf) { free(buf); }

void slime_io_free_names(char **names, size_t count) {
    if (!names) return;
    for (size_t i = 0; i < count; i++) free(names[i]);
    free(names);
}

void slime_io_destroy(slime_io_t *io) {
    if (io && io->vt && io->vt->destroy && io->ctx) {
        io->vt->destroy(io->ctx);
    }
    if (io) {
        io->ctx = NULL;
        io->vt = NULL;
    }
}

static char *dup_str(const char *s) {
    size_t n = strlen(s);
    char *c = (char *)malloc(n + 1);
    if (c) memcpy(c, s, n + 1);
    return c;
}

static int cmp_str_ptr(const void *a, const void *b) {
    const char *sa = *(const char *const *)a;
    const char *sb = *(const char *const *)b;
    return strcmp(sa, sb);
}

