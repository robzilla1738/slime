#!/usr/bin/env python3
"""Apply E02 synchronization instrumentation to a staged slime_tasks.c copy.

This script only edits a scratch copy staged by the Slime compiler driver. It is
called by the experiment clang wrapper and never touches tracked runtime files.
"""
import argparse
import sys
from pathlib import Path

REPLACEMENTS = [
    (
        "fiber-block-end",
        """#else
#define ST_HAS_FIBERS 0
#endif

typedef struct st_worker_arg_t {""",
        """#else
#define ST_HAS_FIBERS 0
#endif

#include "e02_instrument.c"

typedef struct st_worker_arg_t {""",
    ),
    (
        "pool-create-init",
        """slime_task_pool_t *slime_task_pool_create(size_t threads, slime_event_fn hook, void *hook_ctx) {
    slime_task_pool_t *pool = (slime_task_pool_t *)calloc(1, sizeof(slime_task_pool_t));""",
        """slime_task_pool_t *slime_task_pool_create(size_t threads, slime_event_fn hook, void *hook_ctx) {
    e02_process_init();
    slime_task_pool_t *pool = (slime_task_pool_t *)calloc(1, sizeof(slime_task_pool_t));""",
    ),
    (
        "pool-default-workers",
        """slime_task_pool_t *slime_task_pool_create_default(void) {
    return slime_task_pool_create(st_detect_hw_threads(), NULL, NULL);
}""",
        """slime_task_pool_t *slime_task_pool_create_default(void) {
    size_t threads = st_detect_hw_threads();
    const char *workers = getenv("SLIME_E02_WORKERS");
    if (workers && *workers) {
        long n = strtol(workers, NULL, 10);
        if (n > 0 && n <= 64) threads = (size_t)n;
    }
    return slime_task_pool_create(threads, NULL, NULL);
}""",
    ),
    (
        "wake-task-log",
        """static void wake_task(slime_task_pool_t *pool, slime_task_id_t tid) {
    st_wakes_t wakes = {0};""",
        """static void wake_task(slime_task_pool_t *pool, slime_task_id_t tid) {
    e02_wake_task((uint32_t)tid, e02_cur_tid());
    st_wakes_t wakes = {0};""",
    ),
    (
        "chan-signal-wake-log",
        """    if (atomic_load_explicit(&c->wake_armed, memory_order_relaxed) && !c->wake_signaled) {
        c->wake_signaled = true;""",
        """    if (atomic_load_explicit(&c->wake_armed, memory_order_relaxed) && !c->wake_signaled) {
        c->wake_signaled = true;
        e02_wake_chan((uint32_t)c->id, e02_cur_tid());""",
    ),
    (
        "chan-try-send-owned-gate",
        """int slime_chan_try_send_owned(slime_chan_t *chan, const void *item, void *out_rejected) {
    if (!chan || !item) {
        return -1;
    }
    slime_task_id_t wake_recv = 0;""",
        """int slime_chan_try_send_owned(slime_chan_t *chan, const void *item, void *out_rejected) {
    if (!chan || !item) {
        return -1;
    }
    e02_gate(E02_CHAN_TRY_SEND_OWNED, (uint32_t)chan->id);
    slime_task_id_t wake_recv = 0;""",
    ),
    (
        "chan-recv-state-gate",
        """int slime_chan_recv_state(slime_chan_t *chan, void *out_item) {
    if (!chan || !out_item) {
        return -1;
    }
    slime_task_id_t wake_sender = 0;""",
        """int slime_chan_recv_state(slime_chan_t *chan, void *out_item) {
    if (!chan || !out_item) {
        return -1;
    }
    e02_gate(E02_CHAN_RECV_STATE, (uint32_t)chan->id);
    slime_task_id_t wake_sender = 0;""",
    ),
    (
        "chan-recv-wait-gate",
        """int slime_chan_recv_wait_blocking(slime_chan_t *chan, uint64_t deadline_ns, void *out_item) {
    if (!chan || !out_item) {
        return -1;
    }""",
        """int slime_chan_recv_wait_blocking(slime_chan_t *chan, uint64_t deadline_ns, void *out_item) {
    if (!chan || !out_item) {
        return -1;
    }
    e02_gate(E02_CHAN_RECV_WAIT, (uint32_t)chan->id);""",
    ),
    (
        "chan-send-wait-gate",
        """int slime_chan_send_wait_blocking(
    slime_chan_t *chan,
    const void *item,
    uint64_t deadline_ns,
    void *out_rejected) {
    if (!chan || !item) {
        return -1;
    }""",
        """int slime_chan_send_wait_blocking(
    slime_chan_t *chan,
    const void *item,
    uint64_t deadline_ns,
    void *out_rejected) {
    if (!chan || !item) {
        return -1;
    }
    e02_gate(E02_CHAN_SEND_WAIT, (uint32_t)chan->id);""",
    ),
    (
        "chan-close-gate",
        """void slime_chan_close(slime_chan_t *chan, slime_task_id_t by_task) {
    if (!chan) {
        return;
    }""",
        """void slime_chan_close(slime_chan_t *chan, slime_task_id_t by_task) {
    if (!chan) {
        return;
    }
    e02_gate(E02_CHAN_CLOSE, (uint32_t)chan->id);""",
    ),
    (
        "lock-poll-gate",
        """bool slime_lock_poll_acquire(slime_lock_t *lock, slime_task_id_t task_id) {
    if (!lock || !task_id) return false;""",
        """bool slime_lock_poll_acquire(slime_lock_t *lock, slime_task_id_t task_id) {
    if (!lock || !task_id) return false;
    e02_gate(E02_LOCK_POLL, (uint32_t)lock->id);""",
    ),
    (
        "lock-acquire-gate",
        """slime_task_id_t slime_lock_acquire_blocking(slime_lock_t *lock) {
    if (!lock) return 0;""",
        """slime_task_id_t slime_lock_acquire_blocking(slime_lock_t *lock) {
    if (!lock) return 0;
    e02_gate(E02_LOCK_ACQUIRE, (uint32_t)lock->id);""",
    ),
    (
        "lock-release-gate",
        """bool slime_lock_release(slime_lock_t *lock, slime_task_id_t task_id) {
    if (!lock || !task_id) {
        return false;
    }""",
        """bool slime_lock_release(slime_lock_t *lock, slime_task_id_t task_id) {
    if (!lock || !task_id) {
        return false;
    }
    e02_gate(E02_LOCK_RELEASE, (uint32_t)lock->id);""",
    ),
]


def patch_source(text: str) -> str:
    if "e02_instrument.c" in text:
        raise ValueError("staged slime_tasks.c is already patched")
    for name, old, new in REPLACEMENTS:
        count = text.count(old)
        if count != 1:
            raise ValueError(f"anchor {name!r} matched {count} times (expected 1)")
        text = text.replace(old, new, 1)
    return text


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", required=True)
    parser.add_argument("--instrument", required=True)
    parser.add_argument("--patched-out")
    args = parser.parse_args()
    source = Path(args.source)
    text = source.read_text(encoding="utf-8")
    patched = patch_source(text)
    if args.patched_out:
        Path(args.patched_out).write_text(patched, encoding="utf-8")
    source.write_text(patched, encoding="utf-8")
    instrument_dst = source.parent / "e02_instrument.c"
    instrument_dst.write_bytes(Path(args.instrument).read_bytes())
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:  # noqa: BLE001
        print(f"e02 patch-runtime error: {exc}", file=sys.stderr)
        sys.exit(1)
