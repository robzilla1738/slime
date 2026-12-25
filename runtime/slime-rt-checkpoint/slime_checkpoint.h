#ifndef SLIME_CHECKPOINT_H
#define SLIME_CHECKPOINT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SLIME_CKPT_PAGE_SIZE 4096U

typedef struct slime_ckpt_loc_t {
    const char *file;
    uint32_t line;
    uint32_t col;
    const char *func;
} slime_ckpt_loc_t;

typedef struct slime_ckpt_write_op_t {
    uint64_t step;
    uint32_t task_id;
    size_t addr;
    const uint8_t *data;
    size_t len;
    slime_ckpt_loc_t loc;
} slime_ckpt_write_op_t;

typedef struct slime_ckpt_provenance_t {
    bool found;
    uint64_t step;
    uint32_t task_id;
    size_t addr;
    size_t len;
    /* First min(len, 64) bytes before and after the write. */
    uint8_t prev_bytes[64];
    uint8_t new_bytes[64];
    slime_ckpt_loc_t loc;
} slime_ckpt_provenance_t;

typedef struct slime_ckpt_ring_t slime_ckpt_ring_t;

/* Create a CoW 4 KiB dirty-page checkpoint ring covering `mem_len` bytes. */
slime_ckpt_ring_t *slime_ckpt_ring_create(size_t mem_len, size_t max_checkpoints);
void slime_ckpt_ring_destroy(slime_ckpt_ring_t *ring);

/* Write bytes into the active CoW page image and mark touched pages dirty. */
bool slime_ckpt_write(
    slime_ckpt_ring_t *ring,
    uint64_t step,
    uint32_t task_id,
    size_t addr,
    const void *data,
    size_t len,
    slime_ckpt_loc_t loc);

/* Read bytes from the active CoW page image. */
bool slime_ckpt_read(const slime_ckpt_ring_t *ring, size_t addr, void *out, size_t len);

/* Capture an incremental CoW snapshot (only dirty 4 KiB pages copied by refcount). */
bool slime_ckpt_snapshot(slime_ckpt_ring_t *ring, uint64_t step);

/* Restore the latest snapshot with `snapshot_step <= target_step`. */
bool slime_ckpt_restore_for_step(slime_ckpt_ring_t *ring, uint64_t target_step, uint64_t *out_step);

/* Backward write-barrier watchpoint probe over recorded writes up to `at_step`. */
bool slime_ckpt_find_last_write(
    const slime_ckpt_ring_t *ring,
    size_t watch_addr,
    size_t watch_len,
    uint64_t at_step,
    slime_ckpt_provenance_t *out);

size_t slime_ckpt_count(const slime_ckpt_ring_t *ring);
size_t slime_ckpt_dirty_pages_last(const slime_ckpt_ring_t *ring);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_CHECKPOINT_H */
