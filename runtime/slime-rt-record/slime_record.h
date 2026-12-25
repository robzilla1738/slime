/*
 * C11 lock-free per-task .slimerun (SLMRUN01) flight recorder (T14 Phase A).
 * Supports both 4-word (32 B) capability records and 2-word (16 B) batched sync
 * records (Release flush every 64 events), Secret<T> redaction, and binary codec.
 */
#pragma once
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>

#define SLIME_SLMRUN_MAGIC "SLMRUN01"
#define SLIME_SLMRUN_VERSION 1u
#define SLIME_SYNC_WORD_TAG (1ULL << 63)
#define SLIME_SYNC_BATCH_EVENTS 64u

typedef enum {
    SLIME_EV_CAP_CALL = 1,
    SLIME_EV_FS_META_REF = 2,
    SLIME_EV_CANCEL = 3,
    SLIME_EV_CHAN_SEND = 16,
    SLIME_EV_CHAN_RECV = 17,
    SLIME_EV_LOCK_ACQUIRE = 18,
    SLIME_EV_LOCK_RELEASE = 19,
    SLIME_EV_ATOMIC_LOAD = 20,
    SLIME_EV_ATOMIC_STORE = 21
} slime_run_event_kind_t;

typedef struct {
    uint32_t task_id;
    uint16_t kind;
    uint32_t target_id;
    uint64_t seq;
    uint64_t arg_hash;
    uint64_t value;
} slime_run_event_t;

typedef struct {
    _Alignas(64) uint32_t task_id;
    uint64_t *words;
    size_t word_cap;
    size_t local_cursor;
    _Atomic uint64_t flushed_cursor;
    size_t pending_sync;
    int wrapped;
    uint64_t dropped;
} slime_task_ring_t;

int slime_task_ring_init(slime_task_ring_t *r, uint32_t task_id, size_t word_cap);
void slime_task_ring_destroy(slime_task_ring_t *r);
void slime_record_cap(slime_task_ring_t *r, uint16_t kind, uint32_t target_id, uint64_t seq, uint64_t arg_hash, uint64_t value);
void slime_record_sync_batched(slime_task_ring_t *r, uint16_t kind, uint32_t target_id, uint64_t seq);
void slime_record_flush(slime_task_ring_t *r);
int slime_task_ring_decode(const slime_task_ring_t *r, slime_run_event_t **out_events, size_t *out_count);

/* Secret<T> length-preserving redaction & leak verifier. */
void slime_record_scrub_secret(uint8_t *buf, size_t buf_len, size_t offset, size_t span_len);
int slime_record_verify_no_leak(const uint8_t *archive, size_t archive_len, const uint8_t *secret, size_t secret_len);

/* SLMRUN01 minimal header + event binary encode/decode (matches Rust codec verbatim). */
typedef struct {
    uint8_t build_sha256[32];
    uint8_t iface_sha256[32];
    const char *target_triple;
    uint64_t seed;
    uint8_t fidelity;
    uint8_t portable;
    uint32_t ring_tasks;
    uint32_t ring_bytes_per_task;
} slime_slimerun_header_t;

int slime_slimerun_encode(
    const slime_slimerun_header_t *hdr,
    const slime_run_event_t *events,
    size_t event_count,
    uint8_t **out_buf,
    size_t *out_len
);
int slime_slimerun_verify_checksum(const uint8_t *buf, size_t len);
