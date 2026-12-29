#pragma once
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define E03_EVENT_HEADER_BYTES 32u
#define E03_PUBLISH_EVERY 64u

typedef struct {
    uint8_t *buf;
    size_t cap;
    size_t cursor;
    size_t published;
    uint64_t events;
} e03_ring_t;

static inline size_t e03_round8(size_t n) {
    return (n + 7u) & ~(size_t)7u;
}

static inline void e03_copy_segment(uint8_t *dst, const void *src, size_t n) {
    static const uint8_t empty[1] = {0};
    memcpy(dst, src ? src : empty, n);
}

/*
 * Append one event to a private per-core ring. The header is four 64-bit
 * stores, the payload is copied once, and the published cursor uses a
 * Release store every 64 events. Writes wrap modulo the ring capacity.
 */
static inline void e03_ring_event(e03_ring_t *r, uint8_t kind, uint64_t handle,
                                  uint64_t value, const void *payload, size_t plen,
                                  const void *detail, size_t dlen, int copy_bytes) {
    size_t bytes = plen + dlen;
    size_t body = copy_bytes ? e03_round8(bytes) : 0u;
    size_t total = E03_EVENT_HEADER_BYTES + body;
    if (total > r->cap) return;
    if (r->cursor + total > r->cap) r->cursor = 0;
    uint8_t *dst = r->buf + r->cursor;
    uint64_t *w = (uint64_t *)dst;
    w[0] = ((uint64_t)kind << 56) | (uint64_t)(plen & 0xffffffffULL);
    w[1] = r->events + 1u;
    w[2] = handle;
    w[3] = value ^ ((uint64_t)dlen << 32);
    if (copy_bytes) {
        uint8_t *p = dst + E03_EVENT_HEADER_BYTES;
        static const uint8_t empty[1] = {0};
        memcpy(p, payload ? payload : empty, plen);
        memcpy(p + plen, detail ? detail : empty, dlen);
    }
    r->cursor += total;
    r->events++;
    if ((r->events & (E03_PUBLISH_EVERY - 1u)) == 0u) {
        __atomic_store_n(&r->published, r->cursor, __ATOMIC_RELEASE);
    }
}
