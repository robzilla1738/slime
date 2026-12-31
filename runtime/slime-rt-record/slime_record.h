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
    /* v0.0.6 preserved event kinds (immutable). */
    SLIME_EV_CAP_CALL = 1,
    SLIME_EV_FS_META_REF = 2,
    SLIME_EV_CANCEL = 3,
    /* v0.0.7 request/durable/handle boundary event kinds (4..=12). */
    SLIME_EV_REQUEST_START = 4,
    SLIME_EV_TX_PRESTATE = 5,
    SLIME_EV_TX_COMMIT_INTENT = 6,
    SLIME_EV_TX_OUTCOME = 7,
    SLIME_EV_RESPONSE_SENT = 8,
    SLIME_EV_CLIENT_DISCONNECT = 9,
    SLIME_EV_RECORD_GAP = 10,
    SLIME_EV_HANDLE_OPEN = 11,
    SLIME_EV_HANDLE_CLOSE = 12,
    /* v0.0.6 compact 2-word sync event kinds (immutable). */
    SLIME_EV_CHAN_SEND = 16,
    SLIME_EV_CHAN_RECV = 17,
    SLIME_EV_LOCK_ACQUIRE = 18,
    SLIME_EV_LOCK_RELEASE = 19,
    SLIME_EV_ATOMIC_LOAD = 20,
    SLIME_EV_ATOMIC_STORE = 21,
    /* v0.0.7 compact channel/task scheduling event kinds (22..=29). */
    SLIME_EV_CHAN_CLOSE = 22,
    SLIME_EV_CHAN_TRY_SEND = 23,
    SLIME_EV_CHAN_WAIT = 24,
    SLIME_EV_CHAN_WAKE = 25,
    SLIME_EV_CHAN_TIMEOUT = 26,
    SLIME_EV_CHAN_CANCEL = 27,
    SLIME_EV_TASK_PARK = 28,
    SLIME_EV_TASK_RESUME = 29
} slime_run_event_kind_t;

/* Pack/unpack logical generation handles: u64((gen << 32) | slot), gen>=1, slot>=1.
 * Never store raw pointers or OS file descriptors in trace events. */
uint64_t slime_handle_pack(uint32_t generation, uint32_t slot);
int slime_handle_unpack(uint64_t raw, uint32_t *out_generation, uint32_t *out_slot);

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

/* W01 lock-free per-core multicore sync recorder (64 B CompactSyncRecord + SLMMCRR1 raw dump). */
#define SLIME_MCR_RAW_MAGIC "SLMMCRR1"
#define SLIME_MCR_MAX_CORES 1024u

enum {
    SLIME_MCR_CHAN_SEND = 1u,
    SLIME_MCR_CHAN_RECV = 2u,
    SLIME_MCR_CHAN_CLOSE = 5u,
    SLIME_MCR_CHAN_CANCEL = 9u,
    SLIME_MCR_LOCK_ACQUIRE = 10u,
    SLIME_MCR_LOCK_RELEASE = 11u,
    SLIME_MCR_TASK_SPAWN = 18u,
    SLIME_MCR_TASK_TRAP = 22u,
    SLIME_MCR_OUTCOME_OK = 1u,
    SLIME_MCR_OUTCOME_CANCELLED = 6u,
    SLIME_MCR_OUTCOME_TRAP = 10u
};

typedef struct {
    uint64_t core_seq, resource_seq, msg_id, value, outcome_data, dep_seq;
    uint32_t dep_core, resource_id, task_id, meta;
} slime_mcr_record_t;

typedef struct {
    _Alignas(64) uint32_t core_id;
    uint64_t next_seq, dropped;
    size_t len, cap;
    slime_mcr_record_t *records;
} slime_mcr_core_t;

typedef struct {
    uint32_t core_count;
    void *cores_raw;
    slime_mcr_core_t *cores;
    _Atomic uint64_t dropped_overflow;
} slime_mcr_t;

int slime_mcr_init(slime_mcr_t *m, uint32_t core_count, size_t cap_per_core);
void slime_mcr_destroy(slime_mcr_t *m);
void slime_mcr_record(slime_mcr_t *m, uint32_t core_id, uint64_t resource_seq, uint32_t task_id,
    uint32_t resource_id, uint8_t kind, uint8_t outcome_tag, uint64_t outcome_data,
    uint64_t msg_id, uint64_t value, int has_dep, uint32_t dep_core, uint64_t dep_seq,
    uint32_t trusted_sym_id, uint64_t *out_core_seq);
int slime_mcr_encode_raw(const slime_mcr_t *m, uint8_t **out_buf, size_t *out_len);
