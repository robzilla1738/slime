#ifndef SLIME_TASKS_H
#define SLIME_TASKS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
#include <atomic>
extern "C" {
#endif

typedef uint64_t slime_task_id_t;
typedef uint64_t slime_sync_id_t;

typedef enum slime_task_poll_t {
    SLIME_POLL_PENDING = 0,
    SLIME_POLL_YIELDED = 1,
    SLIME_POLL_COMPLETED = 2,
    SLIME_POLL_CANCELLED = 3,
    SLIME_POLL_TRAPPED = 4
} slime_task_poll_t;

typedef enum slime_scope_status_t {
    SLIME_SCOPE_OK = 0,
    SLIME_SCOPE_TRAPPED = 1,
    SLIME_SCOPE_DEADLOCK = 2,
    SLIME_SCOPE_ERR = 3
} slime_scope_status_t;

typedef enum slime_event_kind_t {
    SLIME_EV_TASK_SPAWN = 0,
    SLIME_EV_TASK_TRAP = 1,
    SLIME_EV_CANCEL = 2,
    SLIME_EV_CHAN_SEND = 3,
    SLIME_EV_CHAN_RECV = 4,
    SLIME_EV_CHAN_CLOSE = 5,
    SLIME_EV_LOCK_ACQUIRE = 6,
    SLIME_EV_LOCK_RELEASE = 7
} slime_event_kind_t;

typedef struct slime_runtime_event_t {
    slime_event_kind_t kind;
    slime_task_id_t task_id;
    slime_sync_id_t sync_id;
    uint32_t resource_slot;
    uint64_t seq;
    const char *label;
} slime_runtime_event_t;

typedef void (*slime_event_fn)(const slime_runtime_event_t *ev, void *user_ctx);

typedef struct slime_task_frame_t slime_task_frame_t;
typedef void (*slime_on_cancel_fn)(slime_task_frame_t *frame, uint32_t resource_slot, void *cancel_ctx);
typedef slime_task_poll_t (*slime_task_step_fn)(slime_task_frame_t *frame, void *task_ctx);

typedef struct slime_cancel_entry_t {
    uint32_t resource_slot;
    const char *label;
    slime_on_cancel_fn fn;
    void *ctx;
} slime_cancel_entry_t;

/* Compact pin-free movable task frame: zero interior pointers. */
struct slime_task_frame_t {
    slime_task_id_t id;
    uint32_t state_tag;
    /* A sibling may request cancellation while this step is polling. */
#ifdef __cplusplus
    std::atomic<uint8_t> cancelled;
#else
    _Atomic uint8_t cancelled;
#endif
    uint8_t _pad[3];
    uint8_t *bytes;
    uint32_t byte_len;
    slime_cancel_entry_t *on_cancel;
    uint32_t on_cancel_len;
    uint32_t on_cancel_cap;
    const char *call_site;
    const char *trap_msg;
};

typedef struct slime_deadlock_edge_t {
    slime_task_id_t task_id;
    slime_sync_id_t resource_id;
    const char *resource_label;
    slime_task_id_t holder_id;
    const char *task_site;
    const char *holder_site;
} slime_deadlock_edge_t;

typedef struct slime_deadlock_report_t {
    slime_deadlock_edge_t *edges;
    size_t len;
} slime_deadlock_report_t;

typedef struct slime_task_pool_t slime_task_pool_t;
typedef struct slime_task_scope_t slime_task_scope_t;
typedef struct slime_chan_t slime_chan_t;
typedef struct slime_lock_t slime_lock_t;

/* Frame helpers */
bool slime_frame_register_on_cancel(
    slime_task_frame_t *frame,
    uint32_t resource_slot,
    const char *label,
    slime_on_cancel_fn fn,
    void *ctx);
bool slime_frame_disarm_on_cancel(slime_task_frame_t *frame, uint32_t resource_slot);
void slime_frame_set_step_on_cancel(slime_task_frame_t *frame, bool enabled);
bool slime_frame_write_bytes(slime_task_frame_t *frame, uint32_t offset, const void *src, size_t len);
bool slime_frame_read_bytes(const slime_task_frame_t *frame, uint32_t offset, void *dst, size_t len);

/* Pool & structured scope (`threads == 0` selects deterministic single-thread mode). */
slime_task_pool_t *slime_task_pool_create(size_t threads, slime_event_fn hook, void *hook_ctx);
/* Optional lock-free per-core SLMMCR01 sync sink; attach before spawning tasks or creating locks/chans.
 * `core_id` is in [0, num_workers] (0..threads-1 for workers, threads for non-worker callers, 0 if threads==0). */
typedef struct slime_mcr_event_t {
    uint32_t core_id, task_id, resource_id;
    uint64_t resource_seq, outcome_data, msg_id, value, dep_seq;
    uint32_t dep_core;
    uint8_t kind, outcome_tag;
    int has_dep;
} slime_mcr_event_t;
typedef void (*slime_mcr_fn)(const slime_mcr_event_t *ev, uint64_t *out_core_seq, void *ctx);
bool slime_task_pool_set_mcr(slime_task_pool_t *pool, slime_mcr_fn fn, void *ctx);
/* Size the native spawn pool using the same available CPUs as par for.
 * SLIME_TASK_WORKERS=<positive integer> overrides that count explicitly; 1
 * still creates a real worker thread. Deterministic embedding remains the
 * explicit threads == 0 create call. */
slime_task_pool_t *slime_task_pool_create_default(void);
/* Only the owner may destroy the pool after joining its scopes.
 * Calls from a worker in this pool are ignored. */
void slime_task_pool_destroy(slime_task_pool_t *pool);
size_t slime_task_pool_parked_count(slime_task_pool_t *pool);
size_t slime_task_pool_approx_bytes(slime_task_pool_t *pool);
bool slime_task_pool_step_specific(slime_task_pool_t *pool, slime_task_id_t task_id);
bool slime_task_pool_detect_deadlock(slime_task_pool_t *pool, slime_deadlock_report_t *out);
void slime_deadlock_report_free(slime_deadlock_report_t *report);

slime_task_scope_t *slime_task_scope_create(slime_task_pool_t *pool);
/* Compiler-owned scopes have no host producer. At a blocked admission or
 * join, a group of exclusively internal waits can therefore be cancelled.
 * Externally driven scopes created above remain open to host notification. */
slime_task_scope_t *slime_task_scope_create_closed(slime_task_pool_t *pool);
/* Configure before spawning. Unlike max_in_flight, suspended tasks do not
 * hold a running permit. Zero leaves the running count unbounded. */
bool slime_task_scope_set_running_limit(slime_task_scope_t *scope, size_t limit);
/* A full deterministic scope rejects admission if no runnable task can free a slot. */
void slime_task_scope_set_limit(slime_task_scope_t *scope, size_t max_in_flight);
void slime_task_scope_destroy(slime_task_scope_t *scope);
/* Wait driver selection (SLIME_IO_DRIVER env var overrides AUTO at creation). */
typedef enum slime_io_driver_t {
    SLIME_IO_DRIVER_AUTO = 0,
    SLIME_IO_DRIVER_IO_URING = 1,
    SLIME_IO_DRIVER_EPOLL = 2,
    SLIME_IO_DRIVER_KQUEUE = 3,
    SLIME_IO_DRIVER_POLL = 4,
    SLIME_IO_DRIVER_IOCP = 5
} slime_io_driver_t;

typedef struct slime_task_pool_stats_t {
    size_t cpu_workers;
    size_t helper_count;
    size_t helper_cap;
    size_t blocking_queue_len;
    size_t blocking_queue_cap;
    size_t active_blocking;
    size_t max_admission;
    size_t parked_count;
    uint64_t reactor_wake_count;
    uint64_t last_wake_latency_ns;
    uint64_t max_wake_latency_ns;
    size_t approx_bytes;
    const char *io_driver;
    size_t ready_count;
    size_t running_count;
    size_t runnable_count;
    size_t live_tasks;
    size_t reserved_bytes;
    size_t committed_bytes;
    size_t fiber_cache_count;
    size_t fiber_cache_cap;
    size_t stack_bytes;
} slime_task_pool_stats_t;

typedef int (*slime_blocking_fn)(void *ctx);
typedef void (*slime_blocking_destroy_fn)(void *ctx);

const char *slime_task_pool_io_driver(slime_task_pool_t *pool);
bool slime_task_pool_set_io_driver(slime_task_pool_t *pool, slime_io_driver_t driver);
bool slime_task_pool_configure_admission(
    slime_task_pool_t *pool,
    size_t max_admission,
    size_t max_helpers,
    size_t max_queue);
bool slime_task_pool_set_stack_size(slime_task_pool_t *pool, size_t stack_bytes);
bool slime_task_pool_configure_fiber_cache(slime_task_pool_t *pool, size_t max_per_worker);
void slime_task_pool_get_stats(slime_task_pool_t *pool, slime_task_pool_stats_t *out);

/* Wake every fiber currently parked on `fd` with result -3 so a closing
 * socket/listener never closes or reuses the OS descriptor underneath a wait. */
void slime_task_cancel_fd(int fd);

/* Bounded cooperative blocking adapter for truly blocking file, DB, DNS, and
 * foreign calls. `ctx` remains owned by the adapter via `destroy` until `fn`
 * returns, even after caller timeout or cancellation.
 * Returns: 0 ok, -2 timed out/cancelled, -3 queue full, -1 error. */
int slime_task_run_blocking(
    slime_task_pool_t *pool,
    slime_blocking_fn fn,
    void *ctx,
    slime_blocking_destroy_fn destroy,
    uint64_t deadline_ns,
    int *out_rc);
int slime_task_run_blocking_current(
    slime_blocking_fn fn,
    void *ctx,
    slime_blocking_destroy_fn destroy,
    uint64_t deadline_ns,
    int *out_rc);

/* Cooperative owned-buffer I/O. Kernel operations target an internal refcounted
 * heap buffer so cancelling/timing out never lets an in-flight read or write
 * touch freed caller memory.
 * Returns: 0 ok, -2 timed out/cancelled, -3 descriptor cancelled, -1 error
 * (*out_errno set), 1 caller is not on a threaded fiber. */
int slime_task_io_read_owned(
    int fd, uint8_t *dst, size_t cap, uint64_t deadline_ns, size_t *out_n, int *out_errno);
int slime_task_io_write_owned(
    int fd, const uint8_t *src, size_t len, uint64_t deadline_ns, size_t *out_n, int *out_errno);

/* Yield the active cooperative fiber until `fd` matches `events` (POLLIN/POLLOUT),
 * deadline_ns expires, or task is cancelled. Keep fd open until all waits return.
 * Returns: 0 ready, -2 timed out/cancelled, -3 cancelled via slime_task_cancel_fd,
 * -1 error, 1 caller is not on a fiber. */
int slime_task_wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents);
/* Same as slime_task_wait_fd, but checks `*closing != 0` under the reactor lock
 * so a concurrent close that sets `*closing = 1` before calling
 * slime_task_cancel_fd(fd) cannot miss waking this waiter. */
int slime_task_wait_fd_closing(
    int fd, short events, uint64_t deadline_ns, short *out_revents, const void *closing);
/* Park a fiber until any of `count` descriptors has readiness in `events`,
 * `deadline_ns` expires, or the task is cancelled. With zero descriptors,
 * wait only for the deadline or cancellation. Writes per-descriptor
 * revents for the ready wait and returns: 0 ready, -2 timed out/cancelled,
 * -1 error, 1 caller is not on a threaded fiber. */
int slime_task_wait_fds(const int *fds, const short *events, short *out_revents,
                        size_t count, uint64_t deadline_ns);
/* Same as slime_task_wait_fds, checking `*closing != 0` under the reactor lock
 * so a concurrent close that sets `*closing = 1` before calling
 * slime_task_cancel_fd cannot miss waking this waiter. */
int slime_task_wait_fds_closing(const int *fds, const short *events, short *out_revents,
                                size_t count, uint64_t deadline_ns, const void *closing);
/* Non-blocking descriptor polling for compact tasks (macOS/Linux; returns 1 on
 * unsupported platforms/deterministic pools). Returns 0 ready, -5 pending,
 * -2 timed out/cancelled, -3 closed/cancelled via slime_task_cancel_fd, -1 error. */
#define SLIME_IO_PENDING (-5)
int slime_task_poll_fds(slime_task_id_t tid, const int *fds, const short *events,
                        short *out_revents, size_t count, uint64_t deadline_ns);
void slime_task_poll_fds_cancel(slime_task_id_t tid);
slime_task_id_t slime_task_scope_spawn(
    slime_task_scope_t *scope,
    uint32_t frame_bytes,
    const char *call_site,
    slime_task_step_fn step,
    void *task_ctx);
/* Spawn a stackful cooperative fiber task whose blocking channel waits release the worker thread. */
slime_task_id_t slime_task_scope_spawn_fiber(
    slime_task_scope_t *scope,
    uint32_t frame_bytes,
    const char *call_site,
    slime_task_step_fn step,
    void *task_ctx);
/* Once admitted, exactly one of step or discard takes ownership of task_ctx.
 * Rejection returns zero and leaves ownership with the submitter. */
slime_task_id_t slime_task_scope_spawn_fiber_guarded(
    slime_task_scope_t *scope,
    uint32_t frame_bytes,
    const char *call_site,
    slime_task_step_fn step,
    void *task_ctx,
    void (*discard)(void *));
/* Spawn a compact non-fiber guarded task; on admission, step or discard owns task_ctx once. */
slime_task_id_t slime_task_scope_spawn_guarded(
    slime_task_scope_t *scope, uint32_t frame_bytes, const char *call_site,
    slime_task_step_fn step, void *task_ctx, void (*discard)(void *));
void slime_task_scope_cancel_all(slime_task_scope_t *scope);
void slime_task_scope_set_dl(slime_task_scope_t *scope, uint64_t dl, bool to);
/* Arm a fiber-free monotonic deadline on `scope` via the pool's timer loop. */
bool slime_task_scope_arm_deadline(slime_task_scope_t *scope, uint64_t deadline_ns);
/* Non-blocking bounded spawn for compact tasks: 1 admitted (*out_tid set),
 * 0 rejected/cancelled (*out_tid=0), -1 pending (waiting on submitters), -4 OOM. */
int slime_task_scope_poll_spawn(
    slime_task_scope_t *scope, slime_task_id_t waiter_tid, uint32_t frame_bytes,
    const char *call_site, slime_task_step_fn step, void *task_ctx,
    void (*discard)(void *), bool use_fiber, slime_task_id_t *out_tid);
uint64_t slime_task_scope_stat(slime_task_scope_t *scope, uint64_t field);
/* Non-blocking scope join poll for compact tasks: returns SLIME_SCOPE_* (0..3),
 * SLIME_SCOPE_PENDING (-1) after registering waiter_tid, or -4 on OOM. */
#define SLIME_SCOPE_PENDING (-1)
int slime_task_scope_poll_join(
    slime_task_scope_t *scope, slime_task_id_t waiter_tid,
    slime_task_id_t *out_trap_task, const char **out_trap_msg);
/* In deterministic mode SLIME_SCOPE_ERR can mean pending external input.
 * Resume or cancel those tasks and join again before destroying their scope. */
slime_scope_status_t slime_task_scope_join_all(
    slime_task_scope_t *scope,
    slime_task_id_t *out_trap_task,
    const char **out_trap_msg,
    slime_deadlock_report_t *out_deadlock);

/* Bounded & zero-capacity rendezvous MPMC channel (stores fixed-size items). */
typedef struct slime_chan_stats_t {
    size_t len;
    size_t cap;
    bool closed;
    size_t send_waiters;
    size_t recv_waiters;
    size_t peak_len;
    size_t peak_send_waiters;
    size_t peak_recv_waiters;
    uint64_t sent_total;
    uint64_t recv_total;
    uint64_t rejected_full_total;
    uint64_t rejected_closed_total;
} slime_chan_stats_t;

uint64_t slime_monotonic_now_ns(void);
void slime_task_pool_fire_expired_timers(slime_task_pool_t *pool, uint64_t now_ns);

slime_chan_t *slime_chan_create(
    slime_task_pool_t *pool,
    size_t capacity,
    size_t elem_size,
    const char *label);
slime_chan_t *slime_chan_create_rendezvous(
    slime_task_pool_t *pool,
    size_t elem_size,
    const char *label);
void slime_chan_destroy(slime_chan_t *chan);
/* All poll variants can also return SLIME_CHAN_NO_MEMORY before parking.
 * The channel stays open. A failed change of deadline preserves the prior
 * registration. A failed send leaves the payload with its caller. */
#define SLIME_CHAN_NO_MEMORY (-4)
#define SLIME_CHAN_PENDING (-5)
/* Multi-channel non-consuming select poll for compact tasks: returns ready index (>=0),
 * -1 all closed/empty, -2 timed out, -3 cancelled, -4 OOM, or SLIME_CHAN_PENDING (-5). */
int slime_chan_poll_select(
    slime_chan_t *const *chans, size_t count, slime_task_id_t task_id,
    bool has_deadline, uint64_t deadline_ns, uint64_t now_ns, bool cancelled);
void slime_chan_select_disarm(slime_chan_t *const *chans, size_t count, slime_task_id_t task_id);
/* Returns 1 = sent, 0 = parked (check slime_chan_take_send_result on wake), -1 = closed. */
int slime_chan_poll_send(slime_chan_t *chan, slime_task_id_t task_id, const void *item);
/* Returns 1 = send completed, 0 = still parked, -1 = closed, -2 = timed out, -3 = cancelled. */
int slime_chan_take_send_result(slime_chan_t *chan, slime_task_id_t task_id);
/* Returns 1 = received, 0 = parked, -1 = closed. */
int slime_chan_poll_recv(slime_chan_t *chan, slime_task_id_t task_id, void *out_item);
/* Non-enqueueing try ops (never allocate or append waiters when full/empty).
 * Return 1 = ok, 0 = full/empty, -1 = closed. */
int slime_chan_try_send(slime_chan_t *chan, const void *item);
int slime_chan_try_recv(slime_chan_t *chan, void *out_item);
/* v0.0.7 atomic state & ownership-preserving channel operations. */
/* Returns 1 = Item (copied to out_item), 0 = Empty, -1 = Closed (after drain). */
int slime_chan_recv_state(slime_chan_t *chan, void *out_item);
/* Returns 1 = Ok, 0 = Full (copied to out_rejected), -1 = Closed (copied to out_rejected). */
int slime_chan_try_send_owned(slime_chan_t *chan, const void *item, void *out_rejected);
/* Returns 1 = Ok, 0 = Pending (parked), -1 = Closed, -2 = TimedOut, -3 = Cancelled.
 * Copies unaccepted `item` to `out_rejected` when returning < 0. */
int slime_chan_poll_send_wait(
    slime_chan_t *chan,
    slime_task_id_t task_id,
    const void *item,
    bool has_deadline,
    uint64_t deadline_ns,
    uint64_t now_ns,
    bool cancelled,
    void *out_rejected);
int slime_chan_take_send_wait_result(slime_chan_t *chan, slime_task_id_t task_id, void *out_rejected);
/* Returns 1 = Item (copied to out_item), 0 = Pending (parked), -1 = Closed, -2 = TimedOut, -3 = Cancelled. */
int slime_chan_poll_recv_wait(
    slime_chan_t *chan,
    slime_task_id_t task_id,
    bool has_deadline,
    uint64_t deadline_ns,
    uint64_t now_ns,
    bool cancelled,
    void *out_item);
int slime_chan_poll_recv_wait_seq(
    slime_chan_t *chan,
    slime_task_id_t task_id,
    bool has_deadline,
    uint64_t deadline_ns,
    uint64_t now_ns,
    bool cancelled,
    void *out_item,
    uint64_t *out_deq_seq);
/* Blocking deadline-bounded channel ops for native stackful callers (no extra OS threads). */
int slime_chan_recv_wait_blocking(slime_chan_t *chan, uint64_t deadline_ns, void *out_item);
int slime_chan_send_wait_blocking(
    slime_chan_t *chan,
    const void *item,
    uint64_t deadline_ns,
    void *out_rejected);
/* Returns true if a rendezvous handoff had already committed and was copied to out_item. */
bool slime_chan_cancel_recv_waiter(slime_chan_t *chan, slime_task_id_t task_id, void *out_item);
size_t slime_chan_expire_waiters(slime_chan_t *chan, uint64_t now_ns);
void slime_chan_get_stats(slime_chan_t *chan, slime_chan_stats_t *out_stats);
size_t slime_chan_waiter_count(slime_chan_t *chan);
void slime_chan_close(slime_chan_t *chan, slime_task_id_t by_task);

/* Lazily creates and returns a non-blocking readiness fd for Net.wait
 * (eventfd on Linux, pipe read end on macOS/BSD; -1 on unsupported/error).
 * Each waiter pairs one wake_arm before checking slime_chan_recv_state
 * with one wake_disarm on exit or before rearming. Sends coalesce while
 * the descriptor is readable. */
int slime_chan_wake_fd(slime_chan_t *chan);
void slime_chan_wake_arm(slime_chan_t *chan);
void slime_chan_wake_disarm(slime_chan_t *chan);

/* Fair FIFO ticket lock. */
slime_lock_t *slime_lock_create(slime_task_pool_t *pool, const char *label);
void slime_lock_destroy(slime_lock_t *lock);
bool slime_lock_poll_acquire(slime_lock_t *lock, slime_task_id_t task_id);
/* Return the owner ID for release, or zero on cancellation, re-entry or failure.
 * Fibers park on contention. A cancelled caller must unwind its task. */
slime_task_id_t slime_lock_acquire_blocking(slime_lock_t *lock);
bool slime_lock_release(slime_lock_t *lock, slime_task_id_t task_id);

/* Deterministic fixed-arity binary chunk-tree parallel reduction.
 * `threads == 0` uses detected hardware parallelism (respecting Linux affinity
 * and cgroup CPU limits). `leaf_size == 0` derives a deterministic chunk size
 * from `len` alone so results stay bit-exact across thread counts. */
typedef void (*slime_reduce_leaf_fn)(size_t start, size_t end, void *out_accum, void *user_ctx);
typedef void (*slime_reduce_merge_fn)(const void *left, const void *right, void *out_accum, void *user_ctx);
bool slime_par_for_reduce(
    size_t threads,
    size_t len,
    size_t leaf_size,
    size_t accum_size,
    void *out_result,
    const void *identity,
    slime_reduce_leaf_fn map_leaf,
    slime_reduce_merge_fn merge,
    void *user_ctx);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_TASKS_H */
