/*
 * Slime debug-build ownership annotation checker (`slime_ownership_debug.h`).
 *
 * Instance-owned (zero process globals), dual-mode C11/C++17, freestanding-safe
 * when compiled with `-DSLIME_FREESTANDING`. Validates ownership annotations
 * emitted by `slime bind`:
 *   - owned_ret / owned_out_transfer
 *   - owned_consumed
 *   - borrowed_in / borrowed_out_or_mut / callback_borrowed
 *
 * Catches double-free, consume-of-borrowed, borrow-after-consume, type-tag
 * mismatch, NULL ownership transfer, and leaked live allocations on teardown.
 */

#ifndef SLIME_OWNERSHIP_DEBUG_H
#define SLIME_OWNERSHIP_DEBUG_H

#include "slime_abi_v1.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef enum SlimeOwnershipKind {
    SLIME_OWN_BORROWED_IN = 1,
    SLIME_OWN_BORROWED_OUT_OR_MUT = 2,
    SLIME_OWN_OWNED_RET = 3,
    SLIME_OWN_OWNED_OUT_TRANSFER = 4,
    SLIME_OWN_OWNED_CONSUMED = 5,
    SLIME_OWN_CALLBACK_BORROWED = 6
} SlimeOwnershipKind;

typedef struct SlimeOwnerRecord {
    const void *ptr;
    uint32_t type_tag;
    uint32_t state; /* 0 = empty, 1 = live owned, 2 = consumed/freed, 3 = active borrow */
    uint32_t borrow_count;
    uint32_t mut_borrowed;
    uint64_t owner_thread;
} SlimeOwnerRecord;

typedef struct SlimeOwnerTracker {
    SlimeMemResource backing;
    SlimeOwnerRecord *records;
    size_t cap;
    size_t live_owned;
    size_t leak_count;
    size_t violation_count;
    uint64_t affinity_thread;
    uint32_t has_affinity;
    uint32_t destroyed;
} SlimeOwnerTracker;

int32_t slime_owner_tracker_init(
    SlimeOwnerTracker *tracker,
    SlimeMemResource backing,
    size_t initial_cap,
    SlimeAbiError *out_err);

int32_t slime_owner_tracker_set_thread_affinity(
    SlimeOwnerTracker *tracker,
    uint64_t thread_id,
    SlimeAbiError *out_err);

int32_t slime_owner_tracker_check_thread(
    const SlimeOwnerTracker *tracker,
    uint64_t current_thread_id,
    SlimeAbiError *out_err);

/* Record ownership acquisition (`owned_ret` / `owned_out_transfer`). */
int32_t slime_owner_acquire(
    SlimeOwnerTracker *tracker,
    const void *ptr,
    uint32_t type_tag,
    uint64_t thread_id,
    SlimeAbiError *out_err);

/* Record borrow (`borrowed_in`, `borrowed_out_or_mut`, or `callback_borrowed`).
 * Rejects NULL pointers (unless `allow_null != 0`), consumed pointers,
 * type-tag mismatch, and conflicting mutable/shared borrows. */
int32_t slime_owner_borrow_begin(
    SlimeOwnerTracker *tracker,
    const void *ptr,
    uint32_t type_tag,
    int32_t mutable_borrow,
    int32_t allow_null,
    uint64_t thread_id,
    SlimeAbiError *out_err);

int32_t slime_owner_borrow_end(
    SlimeOwnerTracker *tracker,
    const void *ptr,
    int32_t mutable_borrow,
    uint64_t thread_id,
    SlimeAbiError *out_err);

/* Record ownership consumption (`owned_consumed`, e.g., destructor call).
 * Rejects NULL, unknown/borrowed pointers, double-consume, active borrows,
 * and type-tag mismatch. */
int32_t slime_owner_consume(
    SlimeOwnerTracker *tracker,
    const void *ptr,
    uint32_t type_tag,
    uint64_t thread_id,
    SlimeAbiError *out_err);

/* Finalize tracker; writes count of still-live owned pointers to `out_leaks`
 * and returns SLIME_ABI_ERR_INVALID_ARG if any live owned pointer leaked. */
int32_t slime_owner_tracker_destroy(
    SlimeOwnerTracker *tracker,
    size_t *out_leaks,
    SlimeAbiError *out_err);

/* Returns the caller's opaque thread identifier (0 in freestanding builds). */
uint64_t slime_owner_current_thread_id(void);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_OWNERSHIP_DEBUG_H */
