/*
 * Generic mutex-protected generational handle table for capability bridges.
 * Handle layout: high 32 bits = generation (1..UINT32_MAX), low 32 bits = 1-based slot.
 * Slots reaching UINT32_MAX generations retire permanently and are never reused.
 */
#pragma once

#include <pthread.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    int used;
    int exhausted;
    uint32_t gen;
    void *ptr;
} slime_htab_slot_t;

typedef struct {
    pthread_mutex_t mu;
    slime_htab_slot_t *slots;
    size_t cap;
} slime_htab_t;

#define SLIME_HTAB_INIT { PTHREAD_MUTEX_INITIALIZER, NULL, 0u }

static inline uint64_t slime_htab_pack(size_t idx, uint32_t gen) {
    return ((uint64_t)gen << 32) | (uint64_t)(idx + 1u);
}

static inline slime_htab_slot_t *slime_htab_lookup_locked(slime_htab_t *t, uint64_t h) {
    uint32_t slot = (uint32_t)(h & 0xffffffffu);
    uint32_t gen = (uint32_t)(h >> 32);
    if (!t->slots || slot == 0u || gen == 0u || slot > t->cap) return NULL;
    slime_htab_slot_t *s = &t->slots[slot - 1u];
    if (!s->used || s->exhausted || s->gen != gen || !s->ptr) return NULL;
    return s;
}

static inline void *slime_htab_get_locked(slime_htab_t *t, uint64_t h) {
    slime_htab_slot_t *s = slime_htab_lookup_locked(t, h);
    return s ? s->ptr : NULL;
}

static inline int slime_htab_alloc(slime_htab_t *t, void *ptr, uint64_t *out_h) {
    if (!ptr || !out_h) return 0;
    pthread_mutex_lock(&t->mu);
    for (size_t i = 0; i < t->cap; i++) {
        slime_htab_slot_t *s = &t->slots[i];
        if (!s->used && !s->exhausted) {
            if (s->gen == 0u) s->gen = 1u;
            s->used = 1;
            s->ptr = ptr;
            *out_h = slime_htab_pack(i, s->gen);
            pthread_mutex_unlock(&t->mu);
            return 1;
        }
    }
    if (t->cap >= (size_t)UINT32_MAX || t->cap > SIZE_MAX / 2u) {
        pthread_mutex_unlock(&t->mu);
        return 0;
    }
    size_t ncap = t->cap ? (t->cap * 2u) : 64u;
    if (ncap > (size_t)UINT32_MAX) ncap = (size_t)UINT32_MAX;
    if (ncap > SIZE_MAX / sizeof(*t->slots)) {
        pthread_mutex_unlock(&t->mu);
        return 0;
    }
    slime_htab_slot_t *ns = (slime_htab_slot_t *)realloc(t->slots, ncap * sizeof(*ns));
    if (!ns) {
        pthread_mutex_unlock(&t->mu);
        return 0;
    }
    memset(ns + t->cap, 0, (ncap - t->cap) * sizeof(*ns));
    size_t idx = t->cap;
    t->slots = ns;
    t->cap = ncap;
    t->slots[idx].gen = 1u;
    t->slots[idx].used = 1;
    t->slots[idx].ptr = ptr;
    *out_h = slime_htab_pack(idx, 1u);
    pthread_mutex_unlock(&t->mu);
    return 1;
}

static inline void *slime_htab_take(slime_htab_t *t, uint64_t h) {
    pthread_mutex_lock(&t->mu);
    slime_htab_slot_t *s = slime_htab_lookup_locked(t, h);
    if (!s) {
        pthread_mutex_unlock(&t->mu);
        return NULL;
    }
    void *ptr = s->ptr;
    s->ptr = NULL;
    s->used = 0;
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    pthread_mutex_unlock(&t->mu);
    return ptr;
}
