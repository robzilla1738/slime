/*
 * Slime debug-build ownership annotation checker implementation.
 * Zero process globals; freestanding-safe when built with `-DSLIME_FREESTANDING`.
 */

#include "slime_ownership_debug.h"

#if !defined(SLIME_FREESTANDING) && !defined(_WIN32)
#include <pthread.h>
#endif

#define SLIME_OWN_STATE_EMPTY    0u
#define SLIME_OWN_STATE_LIVE     1u
#define SLIME_OWN_STATE_CONSUMED 2u

static void set_err(SlimeAbiError *out_err, int32_t code, const char *msg, size_t len) {
    if (out_err) {
        *out_err = slime_abi_error_make(code, 0, 1u, 0u, msg, len);
    }
}

static void zero_bytes(void *ptr, size_t n) {
    unsigned char *p = (unsigned char *)ptr;
    for (size_t i = 0; i < n; i++) {
        p[i] = 0u;
    }
}

static int valid_backing(const SlimeMemResource *res) {
    return res && res->vtable && res->vtable->alloc && res->vtable->dealloc;
}

static int checked_mul_size(size_t a, size_t b, size_t *out) {
    if (a != 0 && b > ((size_t)-1) / a) {
        return 0;
    }
    *out = a * b;
    return 1;
}

static SlimeOwnerRecord *find_record(SlimeOwnerTracker *tracker, const void *ptr) {
    for (size_t i = 0; i < tracker->cap; i++) {
        if (tracker->records[i].state != SLIME_OWN_STATE_EMPTY &&
            tracker->records[i].ptr == ptr) {
            return &tracker->records[i];
        }
    }
    return NULL;
}

static int32_t grow_records(SlimeOwnerTracker *tracker, SlimeAbiError *out_err) {
    size_t new_cap = tracker->cap == 0 ? 16u : 0u;
    if (tracker->cap != 0) {
        if (!checked_mul_size(tracker->cap, 2u, &new_cap)) {
            set_err(out_err, SLIME_ABI_ERR_OVERFLOW, "owner tracker capacity overflow", 31);
            return SLIME_ABI_ERR_OVERFLOW;
        }
    }
    size_t new_bytes = 0u;
    size_t old_bytes = 0u;
    if (!checked_mul_size(new_cap, sizeof(SlimeOwnerRecord), &new_bytes) ||
        !checked_mul_size(tracker->cap, sizeof(SlimeOwnerRecord), &old_bytes)) {
        set_err(out_err, SLIME_ABI_ERR_OVERFLOW, "owner tracker byte size overflow", 32);
        return SLIME_ABI_ERR_OVERFLOW;
    }
    SlimeOwnerRecord *next = (SlimeOwnerRecord *)tracker->backing.vtable->alloc(
        tracker->backing.ctx, new_bytes, SLIME_ABI_ALIGNOF(SlimeOwnerRecord));
    if (!next) {
        set_err(out_err, SLIME_ABI_ERR_OOM, "owner tracker allocation failed", 31);
        return SLIME_ABI_ERR_OOM;
    }
    zero_bytes(next, new_bytes);
    for (size_t i = 0; i < tracker->cap; i++) {
        next[i] = tracker->records[i];
    }
    if (tracker->records) {
        tracker->backing.vtable->dealloc(
            tracker->backing.ctx,
            tracker->records,
            old_bytes,
            SLIME_ABI_ALIGNOF(SlimeOwnerRecord));
    }
    tracker->records = next;
    tracker->cap = new_cap;
    return SLIME_ABI_OK;
}

uint64_t slime_owner_current_thread_id(void) {
#if !defined(SLIME_FREESTANDING) && !defined(_WIN32)
    pthread_t tid = pthread_self();
    uint64_t id = 0u;
    const unsigned char *src = (const unsigned char *)&tid;
    unsigned char *dst = (unsigned char *)&id;
    size_t n = sizeof(tid) < sizeof(id) ? sizeof(tid) : sizeof(id);
    for (size_t i = 0; i < n; i++) {
        dst[i] = src[i];
    }
    return id == 0u ? 1u : id;
#else
    return 0u;
#endif
}

int32_t slime_owner_tracker_init(
    SlimeOwnerTracker *tracker,
    SlimeMemResource backing,
    size_t initial_cap,
    SlimeAbiError *out_err) {
    if (!tracker || !valid_backing(&backing)) {
        set_err(out_err, SLIME_ABI_ERR_NULL_PTR, "null tracker or backing allocator", 33);
        return SLIME_ABI_ERR_NULL_PTR;
    }
    zero_bytes(tracker, sizeof(*tracker));
    tracker->backing = backing;
    size_t cap = initial_cap == 0u ? 16u : initial_cap;
    size_t bytes = 0u;
    if (!checked_mul_size(cap, sizeof(SlimeOwnerRecord), &bytes)) {
        set_err(out_err, SLIME_ABI_ERR_OVERFLOW, "owner tracker initial cap overflow", 34);
        return SLIME_ABI_ERR_OVERFLOW;
    }
    SlimeOwnerRecord *recs = (SlimeOwnerRecord *)backing.vtable->alloc(
        backing.ctx, bytes, SLIME_ABI_ALIGNOF(SlimeOwnerRecord));
    if (!recs) {
        set_err(out_err, SLIME_ABI_ERR_OOM, "owner tracker alloc failed", 26);
        return SLIME_ABI_ERR_OOM;
    }
    zero_bytes(recs, bytes);
    tracker->records = recs;
    tracker->cap = cap;
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}

int32_t slime_owner_tracker_set_thread_affinity(
    SlimeOwnerTracker *tracker,
    uint64_t thread_id,
    SlimeAbiError *out_err) {
    if (!tracker || tracker->destroyed) {
        set_err(out_err, SLIME_ABI_ERR_STALE_HANDLE, "tracker not active", 18);
        return SLIME_ABI_ERR_STALE_HANDLE;
    }
    tracker->affinity_thread = thread_id;
    tracker->has_affinity = 1u;
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}

int32_t slime_owner_tracker_check_thread(
    const SlimeOwnerTracker *tracker,
    uint64_t current_thread_id,
    SlimeAbiError *out_err) {
    if (!tracker || tracker->destroyed) {
        set_err(out_err, SLIME_ABI_ERR_STALE_HANDLE, "tracker not active", 18);
        return SLIME_ABI_ERR_STALE_HANDLE;
    }
    if (tracker->has_affinity && tracker->affinity_thread != current_thread_id) {
        set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, "thread affinity violation", 25);
        return SLIME_ABI_ERR_INVALID_ARG;
    }
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}

static int32_t check_live_tracker_and_thread(
    SlimeOwnerTracker *tracker,
    uint64_t thread_id,
    SlimeAbiError *out_err) {
    if (!tracker || tracker->destroyed) {
        set_err(out_err, SLIME_ABI_ERR_STALE_HANDLE, "tracker not active", 18);
        return SLIME_ABI_ERR_STALE_HANDLE;
    }
    if (tracker->has_affinity && tracker->affinity_thread != thread_id) {
        tracker->violation_count++;
        set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, "thread affinity violation", 25);
        return SLIME_ABI_ERR_INVALID_ARG;
    }
    return SLIME_ABI_OK;
}

int32_t slime_owner_acquire(
    SlimeOwnerTracker *tracker,
    const void *ptr,
    uint32_t type_tag,
    uint64_t thread_id,
    SlimeAbiError *out_err) {
    int32_t rc = check_live_tracker_and_thread(tracker, thread_id, out_err);
    if (rc != SLIME_ABI_OK) {
        return rc;
    }
    if (!ptr) {
        tracker->violation_count++;
        set_err(out_err, SLIME_ABI_ERR_NULL_PTR, "null owned pointer transfer", 27);
        return SLIME_ABI_ERR_NULL_PTR;
    }
    SlimeOwnerRecord *existing = find_record(tracker, ptr);
    if (existing) {
        if (existing->state == SLIME_OWN_STATE_LIVE) {
            tracker->violation_count++;
            set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, "duplicate live ownership", 24);
            return SLIME_ABI_ERR_INVALID_ARG;
        }
        /* Re-acquisition of a previously consumed address (allocator reuse). */
        existing->type_tag = type_tag;
        existing->state = SLIME_OWN_STATE_LIVE;
        existing->borrow_count = 0u;
        existing->mut_borrowed = 0u;
        existing->owner_thread = thread_id;
        tracker->live_owned++;
        if (out_err) {
            *out_err = slime_abi_error_ok();
        }
        return SLIME_ABI_OK;
    }
    SlimeOwnerRecord *slot = NULL;
    for (size_t i = 0; i < tracker->cap; i++) {
        if (tracker->records[i].state == SLIME_OWN_STATE_EMPTY) {
            slot = &tracker->records[i];
            break;
        }
    }
    if (!slot) {
        size_t old_cap = tracker->cap;
        rc = grow_records(tracker, out_err);
        if (rc != SLIME_ABI_OK) {
            return rc;
        }
        slot = &tracker->records[old_cap];
    }
    slot->ptr = ptr;
    slot->type_tag = type_tag;
    slot->state = SLIME_OWN_STATE_LIVE;
    slot->borrow_count = 0u;
    slot->mut_borrowed = 0u;
    slot->owner_thread = thread_id;
    tracker->live_owned++;
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}

int32_t slime_owner_borrow_begin(
    SlimeOwnerTracker *tracker,
    const void *ptr,
    uint32_t type_tag,
    int32_t mutable_borrow,
    int32_t allow_null,
    uint64_t thread_id,
    SlimeAbiError *out_err) {
    int32_t rc = check_live_tracker_and_thread(tracker, thread_id, out_err);
    if (rc != SLIME_ABI_OK) {
        return rc;
    }
    if (!ptr) {
        if (allow_null) {
            if (out_err) {
                *out_err = slime_abi_error_ok();
            }
            return SLIME_ABI_OK;
        }
        tracker->violation_count++;
        set_err(out_err, SLIME_ABI_ERR_NULL_PTR, "null borrowed pointer", 21);
        return SLIME_ABI_ERR_NULL_PTR;
    }
    SlimeOwnerRecord *rec = find_record(tracker, ptr);
    if (!rec) {
        /* Foreign caller-owned pointer not tracked as owned: permitted borrow. */
        if (out_err) {
            *out_err = slime_abi_error_ok();
        }
        return SLIME_ABI_OK;
    }
    if (rec->state == SLIME_OWN_STATE_CONSUMED) {
        tracker->violation_count++;
        set_err(out_err, SLIME_ABI_ERR_STALE_HANDLE, "use-after-consume borrow", 24);
        return SLIME_ABI_ERR_STALE_HANDLE;
    }
    if (type_tag != 0u && rec->type_tag != type_tag) {
        tracker->violation_count++;
        set_err(out_err, SLIME_ABI_ERR_WRONG_HANDLE_TYPE, "borrowed handle type mismatch", 29);
        return SLIME_ABI_ERR_WRONG_HANDLE_TYPE;
    }
    if (mutable_borrow) {
        if (rec->borrow_count > 0u || rec->mut_borrowed) {
            tracker->violation_count++;
            set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, "mutable borrow conflicts with active borrow", 43);
            return SLIME_ABI_ERR_INVALID_ARG;
        }
        rec->mut_borrowed = 1u;
    } else {
        if (rec->mut_borrowed) {
            tracker->violation_count++;
            set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, "shared borrow conflicts with mutable borrow", 43);
            return SLIME_ABI_ERR_INVALID_ARG;
        }
        if (rec->borrow_count == UINT32_MAX) {
            tracker->violation_count++;
            set_err(out_err, SLIME_ABI_ERR_OVERFLOW, "borrow count overflow", 21);
            return SLIME_ABI_ERR_OVERFLOW;
        }
        rec->borrow_count++;
    }
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}

int32_t slime_owner_borrow_end(
    SlimeOwnerTracker *tracker,
    const void *ptr,
    int32_t mutable_borrow,
    uint64_t thread_id,
    SlimeAbiError *out_err) {
    int32_t rc = check_live_tracker_and_thread(tracker, thread_id, out_err);
    if (rc != SLIME_ABI_OK) {
        return rc;
    }
    if (!ptr) {
        if (out_err) {
            *out_err = slime_abi_error_ok();
        }
        return SLIME_ABI_OK;
    }
    SlimeOwnerRecord *rec = find_record(tracker, ptr);
    if (!rec) {
        if (out_err) {
            *out_err = slime_abi_error_ok();
        }
        return SLIME_ABI_OK;
    }
    if (mutable_borrow) {
        if (!rec->mut_borrowed) {
            tracker->violation_count++;
            set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, "mismatched mutable borrow end", 29);
            return SLIME_ABI_ERR_INVALID_ARG;
        }
        rec->mut_borrowed = 0u;
    } else {
        if (rec->borrow_count == 0u) {
            tracker->violation_count++;
            set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, "mismatched shared borrow end", 28);
            return SLIME_ABI_ERR_INVALID_ARG;
        }
        rec->borrow_count--;
    }
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}

int32_t slime_owner_consume(
    SlimeOwnerTracker *tracker,
    const void *ptr,
    uint32_t type_tag,
    uint64_t thread_id,
    SlimeAbiError *out_err) {
    int32_t rc = check_live_tracker_and_thread(tracker, thread_id, out_err);
    if (rc != SLIME_ABI_OK) {
        return rc;
    }
    if (!ptr) {
        tracker->violation_count++;
        set_err(out_err, SLIME_ABI_ERR_NULL_PTR, "null consume pointer", 20);
        return SLIME_ABI_ERR_NULL_PTR;
    }
    SlimeOwnerRecord *rec = find_record(tracker, ptr);
    if (!rec) {
        tracker->violation_count++;
        set_err(out_err, SLIME_ABI_ERR_ALLOC_MISMATCH, "consuming untracked or borrowed pointer", 39);
        return SLIME_ABI_ERR_ALLOC_MISMATCH;
    }
    if (rec->state == SLIME_OWN_STATE_CONSUMED) {
        tracker->violation_count++;
        set_err(out_err, SLIME_ABI_ERR_DOUBLE_FREE, "double consume of owned pointer", 31);
        return SLIME_ABI_ERR_DOUBLE_FREE;
    }
    if (type_tag != 0u && rec->type_tag != type_tag) {
        tracker->violation_count++;
        set_err(out_err, SLIME_ABI_ERR_WRONG_HANDLE_TYPE, "consume handle type mismatch", 28);
        return SLIME_ABI_ERR_WRONG_HANDLE_TYPE;
    }
    if (rec->borrow_count > 0u || rec->mut_borrowed) {
        tracker->violation_count++;
        set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, "cannot consume actively borrowed pointer", 40);
        return SLIME_ABI_ERR_INVALID_ARG;
    }
    rec->state = SLIME_OWN_STATE_CONSUMED;
    tracker->live_owned--;
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}

int32_t slime_owner_tracker_destroy(
    SlimeOwnerTracker *tracker,
    size_t *out_leaks,
    SlimeAbiError *out_err) {
    if (!tracker) {
        set_err(out_err, SLIME_ABI_ERR_NULL_PTR, "null tracker", 12);
        return SLIME_ABI_ERR_NULL_PTR;
    }
    if (tracker->destroyed) {
        if (out_leaks) {
            *out_leaks = tracker->leak_count;
        }
        set_err(out_err, SLIME_ABI_ERR_DOUBLE_FREE, "tracker already destroyed", 25);
        return SLIME_ABI_ERR_DOUBLE_FREE;
    }
    size_t leaks = tracker->live_owned;
    tracker->leak_count = leaks;
    tracker->destroyed = 1u;
    if (tracker->records) {
        size_t bytes = tracker->cap * sizeof(SlimeOwnerRecord);
        tracker->backing.vtable->dealloc(
            tracker->backing.ctx,
            tracker->records,
            bytes,
            SLIME_ABI_ALIGNOF(SlimeOwnerRecord));
        tracker->records = NULL;
        tracker->cap = 0u;
    }
    if (out_leaks) {
        *out_leaks = leaks;
    }
    if (leaks > 0u) {
        set_err(out_err, SLIME_ABI_ERR_INVALID_ARG, "owned pointers leaked at scope exit", 35);
        return SLIME_ABI_ERR_INVALID_ARG;
    }
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}
