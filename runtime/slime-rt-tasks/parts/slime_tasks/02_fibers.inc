
#if !defined(_WIN32) && (defined(__aarch64__) || defined(__x86_64__)) && (defined(__APPLE__) || defined(__linux__))
    st_mutex_t io_mu;
    bool io_started;
    bool io_stop;
    int io_driver;
    int io_fd;
    int io_wake_rd;
    int io_wake_wr;
    int io_timer_fd;
    uint64_t io_timer_armed_ns;
    void *uring;
    st_thread_t io_thread;
    struct st_io_slot_t *io_slots;
    size_t io_slots_cap;
    struct st_io_wait_t **io_timers;
    size_t io_timers_len;
    size_t io_timers_cap;
    struct st_io_buf_op_t *io_ops_head;
    struct st_io_buf_op_t *io_ops_tail;
    _Atomic uint64_t reactor_wake_count;
    _Atomic uint64_t last_wake_latency_ns;
    _Atomic uint64_t max_wake_latency_ns;
    struct slime_task_pool_t *pool_prev;
    struct slime_task_pool_t *pool_next;
#elif defined(_WIN32)
    st_mutex_t io_mu;
    bool io_started;
    bool io_stop;
    int io_driver;
    HANDLE iocp;
    SOCKET poll_wake_rd;
    SOCKET poll_wake_wr;
    SOCKET aux_wake_rd;
    SOCKET aux_wake_wr;
    bool aux_started;
    st_thread_t io_thread;
    st_thread_t aux_thread;
    uint64_t next_poll_wait_id;
    struct st_iocp_op_t *io_ops_head;
    struct st_iocp_op_t *io_ops_tail;
    struct st_win_poll_wait_t *win_waits_head;
    struct st_win_poll_wait_t *aux_waits_head;
    struct st_win_timer_t **io_timers;
    size_t io_timers_len;
    size_t io_timers_cap;
    _Atomic uint64_t reactor_wake_count;
    _Atomic uint64_t last_wake_latency_ns;
    _Atomic uint64_t max_wake_latency_ns;
    struct slime_task_pool_t *pool_prev;
    struct slime_task_pool_t *pool_next;
#endif
    /* Shared admission budget + lazy bounded blocking helper pool. */
    st_mutex_t blk_mu;
    st_cond_t blk_cv;
    bool blk_stop;
    size_t max_admission;
    size_t active_cpu;
    size_t cpu_waiters;
    size_t active_blocking;
    size_t blk_helper_count;
    size_t blk_helper_cap;
    size_t blk_queue_len;
    size_t blk_queue_cap;
    st_thread_t *blk_helpers;
    struct st_blocking_job_t *blk_head;
    struct st_blocking_job_t *blk_tail;

    slime_event_fn hook;
    void *hook_ctx;
};

#if defined(_WIN32)
#define ST_HAS_FIBERS 1

struct st_fiber_t {
    void *handle;
    void *worker_fiber;
    slime_task_id_t tid;
    slime_task_pool_t *pool;
    slime_task_frame_t *frame;
    slime_task_step_fn step;
    void *task_ctx;
    slime_task_poll_t result;
    const char *internal_wait;
    bool done;
#if defined(ST_SANITIZER_TSAN)
    void *tsan_fiber;
#endif
};

static _Thread_local st_fiber_t *st_cur_fiber = NULL;

static st_fiber_t *st_get_cur_fiber(void) { return st_cur_fiber; }

static VOID WINAPI st_fiber_trampoline(void *arg) {
    st_fiber_t *f = (st_fiber_t *)arg;
    for (;;) {
        f->result = f->step(f->frame, f->task_ctx);
        f->done = true;
        SLIME_REC_TLS_FLUSH();
        SwitchToFiber(f->worker_fiber);
    }
}

static st_fiber_t *st_fiber_acquire(st_queue_t *worker) {
    st_fiber_t *f = atomic_exchange_explicit(&worker->spare_fiber, NULL, memory_order_acquire);
    if (!f) {
        f = (st_fiber_t *)calloc(1, sizeof(st_fiber_t));
        if (!f) return NULL;
        f->handle = CreateFiberEx(0, 256u * 1024u, FIBER_FLAG_FLOAT_SWITCH, st_fiber_trampoline, f);
        if (!f->handle) {
            free(f);
            return NULL;
        }
    }
    f->done = false;
    f->result = SLIME_POLL_COMPLETED;
    return f;
}

static void st_fiber_free(st_fiber_t *f) {
    if (!f) return;
    DeleteFiber(f->handle);
    free(f);
}

static void st_fiber_release(st_queue_t *worker, st_fiber_t *f) {
    st_fiber_t *old = atomic_exchange_explicit(&worker->spare_fiber, f, memory_order_acq_rel);
    st_fiber_free(old);
}

#elif defined(__aarch64__) || defined(__x86_64__)
#define ST_HAS_FIBERS 1
#ifndef MAP_ANONYMOUS
#define MAP_ANONYMOUS MAP_ANON
#endif

#if defined(__has_feature)
#if __has_feature(address_sanitizer)
#define ST_SANITIZER_ASAN 1
#endif
#if __has_feature(thread_sanitizer)
#define ST_SANITIZER_TSAN 1
#endif
#endif
#if defined(__SANITIZE_ADDRESS__) && !defined(ST_SANITIZER_ASAN)
#define ST_SANITIZER_ASAN 1
#endif
#if defined(__SANITIZE_THREAD__) && !defined(ST_SANITIZER_TSAN)
#define ST_SANITIZER_TSAN 1
#endif
#if defined(ST_SANITIZER_ASAN)
extern void __sanitizer_start_switch_fiber(void **fake_stack_save,
                                           const void *bottom, size_t size);
extern void __sanitizer_finish_switch_fiber(void *fake_stack_save,
                                            const void **bottom_old, size_t *size_old);
#endif
#if defined(ST_SANITIZER_TSAN)
extern void *__tsan_get_current_fiber(void);
extern void *__tsan_create_fiber(unsigned flags);
extern void __tsan_destroy_fiber(void *fiber);
extern void __tsan_switch_to_fiber(void *fiber, unsigned flags);
static _Thread_local void *st_worker_tsan_fiber = NULL;
#endif

typedef struct st_fiber_ctx_t {
#if defined(__aarch64__)
    uint64_t r[22]; /* x19..x28, x29, x30, sp, d8..d15 */
#else
    uint64_t r[8]; /* rbx, rbp, r12..r15, rsp, rip */
#endif
#if defined(ST_SANITIZER_ASAN)
    /* Sanitizer fiber-switch bookkeeping; not touched by st_fiber_swap. */
    void *san_fake_stack;
    const void *san_stack_bottom;
    size_t san_stack_size;
#endif
} st_fiber_ctx_t;

struct st_fiber_t {
    st_fiber_ctx_t ctx;
    st_fiber_ctx_t worker_ctx;
    void *map_base;
    size_t map_size;
    uintptr_t stack_top;
    slime_task_id_t tid;
    slime_task_pool_t *pool;
    slime_task_frame_t *frame;
    slime_task_step_fn step;
    void *task_ctx;
    slime_task_poll_t result;
    /* Non-null only while parked on a dependency internal to the pool.
     * Timers, host events and socket waits can still make progress. */
    const char *internal_wait;
    bool done;
#if defined(ST_SANITIZER_TSAN)
    void *tsan_fiber;
#endif
};

static _Thread_local st_fiber_t *st_cur_fiber = NULL;

static __attribute__((noinline)) st_fiber_t *st_get_cur_fiber(void) {
    st_fiber_t *p = st_cur_fiber;
#if defined(__GNUC__)
    __asm__ volatile("" : "+r"(p));
#endif
    return p;
}

extern void st_fiber_swap(st_fiber_ctx_t *from, const st_fiber_ctx_t *to);

#if defined(__aarch64__)
#if defined(__APPLE__)
#define ST_SWAP_SYM "_st_fiber_swap"
#else
#define ST_SWAP_SYM "st_fiber_swap"
#endif
__asm__(
    ".text\n"
    ".p2align 2\n"
    ".globl " ST_SWAP_SYM "\n"
    ST_SWAP_SYM ":\n"
    "  stp x19, x20, [x0, #0]\n"
    "  stp x21, x22, [x0, #16]\n"
    "  stp x23, x24, [x0, #32]\n"
    "  stp x25, x26, [x0, #48]\n"
    "  stp x27, x28, [x0, #64]\n"
    "  stp x29, x30, [x0, #80]\n"
    "  mov x2, sp\n"
    "  str x2, [x0, #96]\n"
    "  stp d8, d9, [x0, #104]\n"
    "  stp d10, d11, [x0, #120]\n"
    "  stp d12, d13, [x0, #136]\n"
    "  stp d14, d15, [x0, #152]\n"
    "  ldp x19, x20, [x1, #0]\n"
    "  ldp x21, x22, [x1, #16]\n"
    "  ldp x23, x24, [x1, #32]\n"
    "  ldp x25, x26, [x1, #48]\n"
    "  ldp x27, x28, [x1, #64]\n"
    "  ldp x29, x30, [x1, #80]\n"
    "  ldr x2, [x1, #96]\n"
    "  mov sp, x2\n"
    "  ldp d8, d9, [x1, #104]\n"
    "  ldp d10, d11, [x1, #120]\n"
    "  ldp d12, d13, [x1, #136]\n"
    "  ldp d14, d15, [x1, #152]\n"
    "  ret\n"
);
#elif defined(__x86_64__)
#if defined(__APPLE__)
#define ST_SWAP_SYM "_st_fiber_swap"
#else
#define ST_SWAP_SYM "st_fiber_swap"
#endif
__asm__(
    ".text\n"
    ".p2align 4\n"
    ".globl " ST_SWAP_SYM "\n"
    ST_SWAP_SYM ":\n"
    "  mov %rbx, 0(%rdi)\n"
    "  mov %rbp, 8(%rdi)\n"
    "  mov %r12, 16(%rdi)\n"
    "  mov %r13, 24(%rdi)\n"
    "  mov %r14, 32(%rdi)\n"
    "  mov %r15, 40(%rdi)\n"
    "  lea 8(%rsp), %rax\n"
    "  mov %rax, 48(%rdi)\n"
    "  mov (%rsp), %rax\n"
    "  mov %rax, 56(%rdi)\n"
    "  mov 0(%rsi), %rbx\n"
    "  mov 8(%rsi), %rbp\n"
    "  mov 16(%rsi), %r12\n"
    "  mov 24(%rsi), %r13\n"
    "  mov 32(%rsi), %r14\n"
    "  mov 40(%rsi), %r15\n"
    "  mov 48(%rsi), %rsp\n"
    "  jmp *56(%rsi)\n"
);
#endif

static void st_fiber_trampoline(void) {
    st_fiber_t *f = st_get_cur_fiber();
#if defined(ST_SANITIZER_ASAN)
    const void *old_bottom = NULL;
    size_t old_size = 0;
    __sanitizer_finish_switch_fiber(f->ctx.san_fake_stack, &old_bottom, &old_size);
    if (old_bottom && old_size) {
        f->worker_ctx.san_stack_bottom = old_bottom;
        f->worker_ctx.san_stack_size = old_size;
    }
#endif
    f->result = f->step(f->frame, f->task_ctx);
    f->done = true;
    SLIME_REC_TLS_FLUSH();
#if defined(ST_SANITIZER_TSAN)
    __tsan_switch_to_fiber(st_worker_tsan_fiber, 0);
    st_fiber_swap(&f->ctx, &f->worker_ctx);
#elif defined(ST_SANITIZER_ASAN)
    /* The fiber finishes for this task; do not preserve its fake stack. */
    __sanitizer_start_switch_fiber(NULL, f->worker_ctx.san_stack_bottom,
                                   f->worker_ctx.san_stack_size);
    st_fiber_swap(&f->ctx, &f->worker_ctx);
    __sanitizer_finish_switch_fiber(f->ctx.san_fake_stack, NULL, NULL);
#else
    st_fiber_swap(&f->ctx, &f->worker_ctx);
#endif
}

static st_fiber_t *st_fiber_acquire(st_queue_t *worker) {
    st_fiber_t *f = atomic_exchange_explicit(&worker->spare_fiber, NULL, memory_order_acquire);
    if (!f) {
        long ps = sysconf(_SC_PAGESIZE);
        size_t guard = (ps > 0) ? (size_t)ps : 4096u;
        size_t stack_sz = 256u * 1024u;
        size_t total = guard + stack_sz;
        void *base = mmap(NULL, total, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (base == MAP_FAILED) {
            return NULL;
        }
        if (mprotect(base, guard, PROT_NONE) != 0) {
            munmap(base, total);
            return NULL;
        }
        f = (st_fiber_t *)calloc(1, sizeof(st_fiber_t));
        if (!f) {
            munmap(base, total);
            return NULL;
        }
        f->map_base = base;
        f->map_size = total;
        f->stack_top = ((uintptr_t)base + total) & ~(uintptr_t)15u;
#if defined(ST_SANITIZER_TSAN)
        f->tsan_fiber = __tsan_create_fiber(0);
        if (!f->tsan_fiber) {
            munmap(base, total);
            free(f);
            return NULL;
        }
#endif
    }
    memset(&f->ctx, 0, sizeof(f->ctx));
#if defined(ST_SANITIZER_ASAN)
    memset(&f->worker_ctx, 0, sizeof(f->worker_ctx));
    long ps = sysconf(_SC_PAGESIZE);
    size_t guard = (ps > 0) ? (size_t)ps : 4096u;
    f->ctx.san_stack_bottom = (const void *)((uintptr_t)f->map_base + guard);
    f->ctx.san_stack_size = f->map_size - guard;
#endif
#if defined(__aarch64__)
    f->ctx.r[11] = (uint64_t)(uintptr_t)st_fiber_trampoline;
    f->ctx.r[12] = (uint64_t)f->stack_top;
#else
    uintptr_t sp = f->stack_top - 8u;
    *(uint64_t *)sp = 0u;
    f->ctx.r[6] = (uint64_t)sp;
    f->ctx.r[7] = (uint64_t)(uintptr_t)st_fiber_trampoline;
#endif
    f->done = false;
    f->result = SLIME_POLL_COMPLETED;
    return f;
}

static void st_fiber_free(st_fiber_t *f) {
    if (!f) {
        return;
    }
#if defined(ST_SANITIZER_TSAN)
    if (f->tsan_fiber) {
        __tsan_destroy_fiber(f->tsan_fiber);
        f->tsan_fiber = NULL;
    }
#endif
    if (f->map_base) {
        munmap(f->map_base, f->map_size);
    }
    free(f);
}

static void st_fiber_release(st_queue_t *worker, st_fiber_t *f) {
    st_fiber_t *old = atomic_exchange_explicit(&worker->spare_fiber, f, memory_order_acq_rel);
    st_fiber_free(old);
}
#else
#define ST_HAS_FIBERS 0
#endif

#if ST_HAS_FIBERS
static void st_fiber_yield(st_fiber_t *f) {
    /* Flush per-thread recording events before a fiber can resume on another
     * worker thread; otherwise a response event staged here could be written
     * after a close event from the worker that resumes the fiber. */
    SLIME_REC_TLS_FLUSH();
#if defined(_WIN32)
    SwitchToFiber(f->worker_fiber);
#else
#if defined(ST_SANITIZER_TSAN)
    __tsan_switch_to_fiber(st_worker_tsan_fiber, 0);
    st_fiber_swap(&f->ctx, &f->worker_ctx);
#elif defined(ST_SANITIZER_ASAN)
    __sanitizer_start_switch_fiber(&f->ctx.san_fake_stack,
                                   f->worker_ctx.san_stack_bottom,
                                   f->worker_ctx.san_stack_size);
    st_fiber_swap(&f->ctx, &f->worker_ctx);
    __sanitizer_finish_switch_fiber(f->ctx.san_fake_stack, NULL, NULL);
#else
    st_fiber_swap(&f->ctx, &f->worker_ctx);
#endif
#endif
}
#endif
