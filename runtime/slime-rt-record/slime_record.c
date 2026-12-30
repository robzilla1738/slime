/*
 * Strict C11 lock-free per-task .slimerun (SLMRUN01) flight recorder (T14 Phase A).
 */
#include "slime_record.h"

#include <stdlib.h>
#include <string.h>
#include <stdint.h>

static uint64_t fnv1a64(const uint8_t *data, size_t len) {
    uint64_t h = 0xcbf29ce484222325ULL;
    for (size_t i = 0; i < len; i++) {
        h ^= (uint64_t)data[i];
        h *= 0x00000100000001b3ULL;
    }
    return h;
}

static int valid_event_kind(uint16_t k) {
    return (k >= 1 && k <= 12) || (k >= 16 && k <= 29);
}

static int is_compact_sync_kind(uint16_t k) {
    return k >= 16u;
}

uint64_t slime_handle_pack(uint32_t generation, uint32_t slot) {
    if (generation == 0u || slot == 0u) return 0ULL;
    return (((uint64_t)generation) << 32) | (uint64_t)slot;
}

int slime_handle_unpack(uint64_t raw, uint32_t *out_generation, uint32_t *out_slot) {
    uint32_t gen = (uint32_t)(raw >> 32);
    uint32_t slot = (uint32_t)(raw & 0xffffffffULL);
    if (gen == 0u || slot == 0u) return 0;
    if (out_generation) *out_generation = gen;
    if (out_slot) *out_slot = slot;
    return 1;
}

int slime_task_ring_init(slime_task_ring_t *r, uint32_t task_id, size_t word_cap) {
    if (!r) return 0;
    memset(r, 0, sizeof(*r));
    size_t cap = (word_cap < 8u ? 8u : word_cap) & ~(size_t)3u;
    r->words = (uint64_t *)calloc(cap, sizeof(uint64_t));
    if (!r->words) return 0;
    r->task_id = task_id;
    r->word_cap = cap;
    atomic_init(&r->flushed_cursor, 0);
    return 1;
}

void slime_task_ring_destroy(slime_task_ring_t *r) {
    if (!r) return;
    free(r->words);
    r->words = NULL;
    r->word_cap = 0;
}

void slime_record_cap(slime_task_ring_t *r, uint16_t kind, uint32_t target_id, uint64_t seq, uint64_t arg_hash, uint64_t value) {
    if (!r || !r->words) return;
    if (r->local_cursor + 4u > r->word_cap) {
        r->wrapped = 1;
        r->dropped++;
        return;
    }
    size_t i = r->local_cursor;
    r->words[i] = ((uint64_t)(kind & 0x7fffu)) | ((uint64_t)target_id << 16);
    r->words[i + 1] = seq;
    r->words[i + 2] = arg_hash;
    r->words[i + 3] = value;
    r->local_cursor = i + 4u;
    atomic_store_explicit(&r->flushed_cursor, (uint64_t)r->local_cursor, memory_order_release);
    r->pending_sync = 0;
}

void slime_record_sync_batched(slime_task_ring_t *r, uint16_t kind, uint32_t target_id, uint64_t seq) {
    if (!r || !r->words) return;
    if (r->local_cursor + 2u > r->word_cap) {
        r->wrapped = 1;
        r->dropped++;
        return;
    }
    size_t i = r->local_cursor;
    r->words[i] = SLIME_SYNC_WORD_TAG | ((uint64_t)(kind & 0x7fffu)) | ((uint64_t)target_id << 16);
    r->words[i + 1] = seq;
    r->local_cursor = i + 2u;
    r->pending_sync++;
    if (r->pending_sync >= SLIME_SYNC_BATCH_EVENTS) {
        atomic_store_explicit(&r->flushed_cursor, (uint64_t)r->local_cursor, memory_order_release);
        r->pending_sync = 0;
    }
}

void slime_record_flush(slime_task_ring_t *r) {
    if (!r || !r->words) return;
    if (r->pending_sync > 0) {
        atomic_store_explicit(&r->flushed_cursor, (uint64_t)r->local_cursor, memory_order_release);
        r->pending_sync = 0;
    }
}

int slime_task_ring_decode(const slime_task_ring_t *r, slime_run_event_t **out_events, size_t *out_count) {
    if (!r || !out_events || !out_count) return 0;
    size_t len = (size_t)atomic_load_explicit(&r->flushed_cursor, memory_order_acquire);
    if (len > r->word_cap) return 0;
    size_t cap = (len / 2u) + 1u;
    slime_run_event_t *evs = (slime_run_event_t *)malloc(cap * sizeof(slime_run_event_t));
    if (!evs) return 0;
    size_t count = 0, i = 0;
    while (i < len) {
        uint64_t w0 = r->words[i];
        int is_sync = (w0 & SLIME_SYNC_WORD_TAG) != 0ULL;
        uint16_t kind = (uint16_t)(w0 & 0x7fffu);
        if (!valid_event_kind(kind) || is_sync != is_compact_sync_kind(kind)) { free(evs); return 0; }
        uint32_t target_id = (uint32_t)((w0 >> 16) & 0xffffffffULL);
        slime_run_event_t ev;
        ev.task_id = r->task_id;
        ev.kind = kind;
        ev.target_id = target_id;
        if (is_sync) {
            if (i + 2u > len) { free(evs); return 0; }
            ev.seq = r->words[i + 1];
            ev.arg_hash = 0;
            ev.value = 0;
            i += 2u;
        } else {
            if (i + 4u > len) { free(evs); return 0; }
            ev.seq = r->words[i + 1];
            ev.arg_hash = r->words[i + 2];
            ev.value = r->words[i + 3];
            i += 4u;
        }
        evs[count++] = ev;
    }
    *out_events = evs;
    *out_count = count;
    return 1;
}

void slime_record_scrub_secret(uint8_t *buf, size_t buf_len, size_t offset, size_t span_len) {
    if (!buf || offset >= buf_len) return;
    size_t avail = buf_len - offset, n = (span_len < avail) ? span_len : avail;
    volatile uint8_t *vp = buf + offset;
    for (size_t i = 0; i < n; i++) vp[i] = 0;
}

int slime_record_verify_no_leak(const uint8_t *archive, size_t archive_len, const uint8_t *secret, size_t secret_len) {
    if (!secret || secret_len == 0 || secret_len > archive_len) return 1;
    if (!archive) return 0;
    for (size_t i = 0; i <= archive_len - secret_len; i++) {
        if (memcmp(archive + i, secret, secret_len) == 0) return 0;
    }
    return 1;
}

static void put_u16(uint8_t **p, uint16_t v) {
    (*p)[0] = (uint8_t)(v & 0xffu);
    (*p)[1] = (uint8_t)((v >> 8) & 0xffu);
    *p += 2;
}

static void put_u32(uint8_t **p, uint32_t v) {
    for (int i = 0; i < 4; i++) (*p)[i] = (uint8_t)((v >> (i * 8)) & 0xffu);
    *p += 4;
}

static void put_u64(uint8_t **p, uint64_t v) {
    for (int i = 0; i < 8; i++) (*p)[i] = (uint8_t)((v >> (i * 8)) & 0xffu);
    *p += 8;
}

int slime_slimerun_encode(
    const slime_slimerun_header_t *hdr,
    const slime_run_event_t *events,
    size_t event_count,
    uint8_t **out_buf,
    size_t *out_len
) {
    if (!hdr || !out_buf || !out_len) return 0;
    if (event_count > 0 && !events) return 0;
    const char *triple = hdr->target_triple ? hdr->target_triple : "local";
    size_t tlen = strlen(triple);
    if (tlen > UINT32_MAX || event_count > UINT32_MAX) return 0;
    size_t fixed_body = 2u + 32u + 32u + 4u + 8u + 1u + 1u + 4u + 4u + 4u + 4u + 4u + 4u + 1u;
    if (tlen > SIZE_MAX - fixed_body - 16u) return 0;
    size_t base_len = fixed_body + tlen;
    if (event_count > (SIZE_MAX - base_len - 16u) / 34u) return 0;
    size_t body_len = base_len + event_count * 34u;
    size_t total = 8u + body_len + 8u;
    uint8_t *buf = (uint8_t *)malloc(total);
    if (!buf) return 0;
    memcpy(buf, SLIME_SLMRUN_MAGIC, 8);
    uint8_t *p = buf + 8;
    put_u16(&p, SLIME_SLMRUN_VERSION);
    memcpy(p, hdr->build_sha256, 32); p += 32;
    memcpy(p, hdr->iface_sha256, 32); p += 32;
    put_u32(&p, (uint32_t)tlen);
    memcpy(p, triple, tlen); p += tlen;
    put_u64(&p, hdr->seed);
    *p++ = hdr->fidelity;
    *p++ = hdr->portable;
    put_u32(&p, hdr->ring_tasks);
    put_u32(&p, hdr->ring_bytes_per_task);
    put_u32(&p, (uint32_t)event_count);
    for (size_t i = 0; i < event_count; i++) {
        put_u32(&p, events[i].task_id);
        put_u16(&p, events[i].kind);
        put_u32(&p, events[i].target_id);
        put_u64(&p, events[i].seq);
        put_u64(&p, events[i].arg_hash);
        put_u64(&p, events[i].value);
    }
    put_u32(&p, 0); /* fs_refs */
    put_u32(&p, 0); /* snapshots */
    put_u32(&p, 0); /* payloads */
    *p++ = 0;       /* embedded_tape absent */
    uint64_t csum = fnv1a64(buf + 8, body_len);
    put_u64(&p, csum);
    *out_buf = buf;
    *out_len = total;
    return 1;
}

int slime_slimerun_verify_checksum(const uint8_t *buf, size_t len) {
    if (!buf || len < 16 || memcmp(buf, SLIME_SLMRUN_MAGIC, 8) != 0) return 0;
    size_t body_len = len - 16;
    uint64_t want = 0;
    for (int i = 0; i < 8; i++) want |= (uint64_t)buf[len - 8 + i] << (i * 8);
    return fnv1a64(buf + 8, body_len) == want;
}
