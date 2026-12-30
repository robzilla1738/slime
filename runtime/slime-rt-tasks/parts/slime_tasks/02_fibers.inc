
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
    _Atomic size_t active_cpu_atomic;
    _Atomic uint32_t blk_engaged;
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
    size_t stack_bytes;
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

#if (defined(__GNUC__) || defined(__clang__)) && !defined(_WIN32)
__attribute__((weak)) void slime_rt_swap_frame_tls(void **save_to, void **load_from) { (void)save_to; (void)load_from; }
#else
static void slime_rt_swap_frame_tls(void **save_to, void **load_from) { (void)save_to; (void)load_from; }
#endif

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

static void st_fiber_free(st_fiber_t *f);

static st_fiber_t *st_fiber_acquire(slime_task_pool_t *pool, size_t widx) {
    st_queue_t *worker = &pool->queues[widx];
    size_t want_stack = pool->fiber_stack_bytes ? pool->fiber_stack_bytes : (256u * 1024u);
    size_t cache_cap = atomic_load_explicit(&pool->fiber_cache_cap, memory_order_relaxed);
    st_fiber_t *f = atomic_exchange_explicit(&worker->spare_fiber, NULL, memory_order_acquire);
    if (f) {
        atomic_fetch_sub_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
    } else if (cache_cap > 1u) {
        st_mutex_lock(&worker->mu);
        if (worker->extra_fibers_len > 0u) {
            f = worker->extra_fibers[--worker->extra_fibers_len];
            atomic_fetch_sub_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
        }
        st_mutex_unlock(&worker->mu);
    }
    if (f && f->stack_bytes != want_stack) {
        st_fiber_free(f);
        f = NULL;
    }
    if (!f) {
        size_t stack_sz = want_stack;
        f = (st_fiber_t *)calloc(1, sizeof(st_fiber_t));
        if (!f) return NULL;
        f->handle = CreateFiberEx(0, stack_sz, FIBER_FLAG_FLOAT_SWITCH, st_fiber_trampoline, f);
        if (!f->handle) {
            free(f);
            return NULL;
        }
        f->pool = pool;
        f->stack_bytes = stack_sz;
        atomic_fetch_add_explicit(&pool->reserved_stack_bytes, stack_sz, memory_order_relaxed);
    }
    f->done = false;
    f->result = SLIME_POLL_COMPLETED;
    return f;
}

#if defined(__GNUC__) || defined(__clang__)
static __attribute__((noinline)) void st_fiber_free(st_fiber_t *f) {
#else
static void st_fiber_free(st_fiber_t *f) {
#endif
    if (!f) return;
    if (f->pool) {
        atomic_fetch_sub_explicit(&f->pool->reserved_stack_bytes, f->stack_bytes, memory_order_relaxed);
    }
    DeleteFiber(f->handle);
    free(f);
}

static void st_fiber_release(slime_task_pool_t *pool, size_t widx, st_fiber_t *f) {
    if (!f) return;
#if !defined(ST_SANITIZER_ASAN) && !defined(ST_SANITIZER_TSAN)
    if (f->map_base && f->guard_bytes > 0u && f->stack_committed > f->stack_initial) {
        size_t shrink = f->stack_committed - f->stack_initial;
        void *lo = (void *)((uintptr_t)f->map_base + f->map_size - f->stack_committed);
        if (mprotect(lo, shrink, PROT_NONE) == 0) {
            (void)madvise(lo, shrink, MADV_DONTNEED);
            f->stack_committed = f->stack_initial;
        }
    }
#endif
    st_queue_t *worker = &pool->queues[widx];
    size_t cache_cap = atomic_load_explicit(&pool->fiber_cache_cap, memory_order_relaxed);
    if (cache_cap == 0u) {
        st_fiber_free(f);
        return;
    }
    st_fiber_t *old = atomic_exchange_explicit(&worker->spare_fiber, f, memory_order_acq_rel);
    if (!old) {
        atomic_fetch_add_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
        return;
    }
    if (cache_cap > 1u) {
        bool stored = false;
        st_mutex_lock(&worker->mu);
        size_t max_extra = cache_cap - 1u;
        if (worker->extra_fibers_len < max_extra) {
            if (worker->extra_fibers_len == worker->extra_fibers_cap) {
                size_t nc = worker->extra_fibers_cap ? worker->extra_fibers_cap * 2u : 4u;
                if (nc > max_extra) nc = max_extra;
                st_fiber_t **grown = (st_fiber_t **)realloc(worker->extra_fibers, nc * sizeof(*grown));
                if (grown) {
                    worker->extra_fibers = grown;
                    worker->extra_fibers_cap = nc;
                }
            }
            if (worker->extra_fibers_len < worker->extra_fibers_cap) {
                worker->extra_fibers[worker->extra_fibers_len++] = old;
                atomic_fetch_add_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
                stored = true;
            }
        }
        st_mutex_unlock(&worker->mu);
        if (stored) return;
    }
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
    size_t guard_bytes;
    size_t stack_initial;
    size_t stack_committed;
    uintptr_t stack_top;
    void *rt_frames;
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

#if (defined(__GNUC__) || defined(__clang__)) && !defined(_WIN32)
__attribute__((weak)) void slime_rt_swap_frame_tls(void **save_to, void **load_from) { (void)save_to; (void)load_from; }
#else
static void slime_rt_swap_frame_tls(void **save_to, void **load_from) { (void)save_to; (void)load_from; }
#endif

#if defined(__GNUC__) || defined(__clang__)
#define ST_FIBER_NOINLINE __attribute__((noinline))
#else
#define ST_FIBER_NOINLINE
#endif

#if !defined(ST_SANITIZER_ASAN) && !defined(ST_SANITIZER_TSAN)
#include <signal.h>
static pthread_once_t st_guard_once = PTHREAD_ONCE_INIT;
static pthread_key_t st_altstack_key;
static struct sigaction st_prev_sigsegv;
static struct sigaction st_prev_sigbus;
static _Atomic uint8_t st_guard_installed = 0;

static ST_FIBER_NOINLINE char *st_append_str(char *dst, const char *end, const char *s) {
    if (!s) return dst;
    while (*s && dst < end) *dst++ = *s++;
    return dst;
}

static ST_FIBER_NOINLINE char *st_append_u64(char *dst, const char *end, uint64_t v) {
    char tmp[24];
    size_t n = 0;
    if (v == 0) tmp[n++] = '0';
    while (v > 0 && n < sizeof(tmp)) {
        tmp[n++] = (char)('0' + (v % 10u));
        v /= 10u;
    }
    while (n > 0 && dst < end) *dst++ = tmp[--n];
    return dst;
}

static void st_chain_signal(const struct sigaction *prev, int sig, siginfo_t *info, void *uc) {
    if (prev && (prev->sa_flags & SA_SIGINFO) && prev->sa_sigaction) {
        prev->sa_sigaction(sig, info, uc);
        return;
    }
    if (prev && prev->sa_handler != SIG_DFL && prev->sa_handler != SIG_IGN && prev->sa_handler != NULL) {
        prev->sa_handler(sig);
        return;
    }
    signal(sig, SIG_DFL);
    raise(sig);
}

static void st_guard_sigaction(int sig, siginfo_t *info, void *uc) {
    st_fiber_t *f = st_cur_fiber;
    if (f && f->map_base && f->guard_bytes > 0 && info) {
        uintptr_t addr = (uintptr_t)info->si_addr;
        uintptr_t base = (uintptr_t)f->map_base;
        size_t stack_max = f->map_size > f->guard_bytes ? (f->map_size - f->guard_bytes) : 0;
        if (addr >= base + f->guard_bytes && addr < base + f->map_size - f->stack_committed) {
            size_t next = f->stack_committed;
            while (next < stack_max && addr < base + f->map_size - next) {
                next = (next > stack_max / 2u) ? stack_max : (next * 2u);
            }
            uintptr_t new_lo = base + f->map_size - next;
            if (next > f->stack_committed
                && mprotect((void *)new_lo, next - f->stack_committed, PROT_READ | PROT_WRITE) == 0) {
                f->stack_committed = next;
                return;
            }
        }
        if (addr >= base && addr < base + f->guard_bytes) {
            char msg[320];
            char *p = msg;
            char *end = msg + sizeof(msg) - 1;
            const char *site = (f->frame && f->frame->call_site && f->frame->call_site[0])
                ? f->frame->call_site : "<unknown>";
            p = st_append_str(p, end, "slime task stack overflow: task=");
            p = st_append_u64(p, end, f->tid);
            p = st_append_str(p, end, " call_site=");
            p = st_append_str(p, end, site);
            p = st_append_str(p, end, " stack_bytes=");
            p = st_append_u64(p, end, (uint64_t)stack_max);
            p = st_append_str(p, end, " guard_bytes=");
            p = st_append_u64(p, end, (uint64_t)f->guard_bytes);
            if (p < end) *p++ = '\n';
            ssize_t ignored = write(STDERR_FILENO, msg, (size_t)(p - msg));
            (void)ignored;
            _exit(134);
        }
    }
    st_chain_signal(sig == SIGBUS ? &st_prev_sigbus : &st_prev_sigsegv, sig, info, uc);
}

static void st_altstack_free(void *ptr) {
    if (!ptr) return;
    stack_t cur;
    if (sigaltstack(NULL, &cur) == 0 && cur.ss_sp == ptr && !(cur.ss_flags & SS_DISABLE)) {
        stack_t dis;
        memset(&dis, 0, sizeof(dis));
        dis.ss_flags = SS_DISABLE;
        (void)sigaltstack(&dis, NULL);
    }
    free(ptr);
}

static void st_guard_init_once(void) {
    if (pthread_key_create(&st_altstack_key, st_altstack_free) != 0) {
        return;
    }
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_sigaction = st_guard_sigaction;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigemptyset(&sa.sa_mask);
    (void)sigaction(SIGSEGV, &sa, &st_prev_sigsegv);
    (void)sigaction(SIGBUS, &sa, &st_prev_sigbus);
    atomic_store_explicit(&st_guard_installed, 1, memory_order_release);
}

static void st_ensure_guard_altstack(void) {
    (void)pthread_once(&st_guard_once, st_guard_init_once);
    if (!atomic_load_explicit(&st_guard_installed, memory_order_acquire)) {
        return;
    }
    if (pthread_getspecific(st_altstack_key) != NULL) {
        return;
    }
    stack_t cur;
    if (sigaltstack(NULL, &cur) == 0 && !(cur.ss_flags & SS_DISABLE) && cur.ss_size >= (size_t)SIGSTKSZ) {
        return;
    }
    size_t sz = (size_t)SIGSTKSZ < 32768u ? 32768u : (size_t)SIGSTKSZ;
    void *mem = malloc(sz);
    if (!mem) return;
    stack_t ss;
    memset(&ss, 0, sizeof(ss));
    ss.ss_sp = mem;
    ss.ss_size = sz;
    if (sigaltstack(&ss, NULL) == 0) {
        (void)pthread_setspecific(st_altstack_key, mem);
    } else {
        free(mem);
    }
}
#else
static void st_ensure_guard_altstack(void) {}
#endif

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

static size_t st_fiber_resident_bytes(const st_fiber_t *f) {
    if (!f || !f->map_base || f->map_size <= f->guard_bytes) {
        return 0;
    }
#if defined(__linux__) || defined(__APPLE__)
    long ps = sysconf(_SC_PAGESIZE);
    size_t page = (ps > 0) ? (size_t)ps : 4096u;
    size_t stack_sz = f->map_size - f->guard_bytes;
    size_t pages = (stack_sz + page - 1u) / page;
    unsigned char vec_buf[256];
    unsigned char *vec = pages <= sizeof(vec_buf) ? vec_buf : (unsigned char *)malloc(pages);
    if (!vec) return 0;
    size_t resident = 0;
#if defined(__APPLE__)
    int rc = mincore((caddr_t)((uintptr_t)f->map_base + f->guard_bytes), stack_sz, (char *)vec);
#else
    int rc = mincore((void *)((uintptr_t)f->map_base + f->guard_bytes), stack_sz, vec);
#endif
    if (rc == 0) {
        for (size_t i = 0; i < pages; i++) {
            if (vec[i] & 1u) resident += page;
        }
    }
    if (vec != vec_buf) free(vec);
    return resident;
#else
    return 0;
#endif
}

static size_t st_align_stack_size(size_t requested) {
    long ps = sysconf(_SC_PAGESIZE);
    size_t page = (ps > 0) ? (size_t)ps : 4096u;
    if (requested == 0u || requested > SIZE_MAX - (2u * page - 1u)) return 0u;
    size_t min_sz = page * 4u;
    if (min_sz < 65536u) min_sz = 65536u;
    size_t sz = requested < min_sz ? min_sz : requested;
    return (sz + page - 1u) & ~(page - 1u);
}

static void st_fiber_free(st_fiber_t *f);

static st_fiber_t *st_fiber_acquire(slime_task_pool_t *pool, size_t widx) {
    st_queue_t *worker = &pool->queues[widx];
    size_t want_stack = pool->fiber_stack_bytes ? pool->fiber_stack_bytes : (256u * 1024u);
    size_t want_max = (!pool->fiber_stack_explicit && want_stack == 256u * 1024u) ? (8u * 1024u * 1024u) : want_stack;
    size_t cache_cap = atomic_load_explicit(&pool->fiber_cache_cap, memory_order_relaxed);
    st_fiber_t *f = atomic_exchange_explicit(&worker->spare_fiber, NULL, memory_order_acquire);
    if (f) {
        atomic_fetch_sub_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
    } else if (cache_cap > 1u) {
        st_mutex_lock(&worker->mu);
        if (worker->extra_fibers_len > 0u) {
            f = worker->extra_fibers[--worker->extra_fibers_len];
            atomic_fetch_sub_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
        }
        st_mutex_unlock(&worker->mu);
    }
    if (f && f->map_size - f->guard_bytes != want_max) {
        st_fiber_free(f);
        f = NULL;
    }
    if (!f) {
        long ps = sysconf(_SC_PAGESIZE);
        size_t guard = (ps > 0) ? (size_t)ps : 4096u;
        size_t total = guard + want_max;
#if defined(ST_SANITIZER_ASAN) || defined(ST_SANITIZER_TSAN)
        int init_prot = PROT_READ | PROT_WRITE, mp_prot = PROT_NONE;
        size_t mp_off = 0, mp_len = guard, init_commit = want_max;
#else
        int init_prot = PROT_NONE, mp_prot = PROT_READ | PROT_WRITE;
        size_t mp_off = total - want_stack, mp_len = want_stack, init_commit = want_stack;
#endif
        void *base = mmap(NULL, total, init_prot, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (base == MAP_FAILED) return NULL;
        if (mprotect((void *)((uintptr_t)base + mp_off), mp_len, mp_prot) != 0) {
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
        f->guard_bytes = guard;
        f->stack_initial = want_stack;
        f->stack_committed = init_commit;
        f->pool = pool;
        f->stack_top = ((uintptr_t)base + total) & ~(uintptr_t)15u;
        atomic_fetch_add_explicit(&pool->reserved_stack_bytes, total, memory_order_relaxed);
#if defined(ST_SANITIZER_TSAN)
        f->tsan_fiber = __tsan_create_fiber(0);
        if (!f->tsan_fiber) {
            atomic_fetch_sub_explicit(&pool->reserved_stack_bytes, total, memory_order_relaxed);
            munmap(base, total);
            free(f);
            return NULL;
        }
#endif
    }
    memset(&f->ctx, 0, sizeof(f->ctx));
#if defined(ST_SANITIZER_ASAN)
    memset(&f->worker_ctx, 0, sizeof(f->worker_ctx));
    f->ctx.san_stack_bottom = (const void *)((uintptr_t)f->map_base + f->guard_bytes);
    f->ctx.san_stack_size = f->map_size - f->guard_bytes;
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

static ST_FIBER_NOINLINE void st_fiber_free(st_fiber_t *f) {
    if (!f) return;
    slime_rt_swap_frame_tls(NULL, &f->rt_frames);
#if defined(ST_SANITIZER_TSAN)
    if (f->tsan_fiber) {
        __tsan_destroy_fiber(f->tsan_fiber);
        f->tsan_fiber = NULL;
    }
#endif
    if (f->map_base) {
        if (f->pool) {
            atomic_fetch_sub_explicit(&f->pool->reserved_stack_bytes, f->map_size, memory_order_relaxed);
        }
        munmap(f->map_base, f->map_size);
    }
    free(f);
}

static void st_fiber_release(slime_task_pool_t *pool, size_t widx, st_fiber_t *f) {
    if (!f) return;
#if !defined(ST_SANITIZER_ASAN) && !defined(ST_SANITIZER_TSAN)
    if (f->map_base && f->guard_bytes > 0u && f->stack_committed > f->stack_initial) {
        size_t shrink = f->stack_committed - f->stack_initial;
        void *lo = (void *)((uintptr_t)f->map_base + f->map_size - f->stack_committed);
        if (mprotect(lo, shrink, PROT_NONE) == 0) {
            (void)madvise(lo, shrink, MADV_DONTNEED);
            f->stack_committed = f->stack_initial;
        }
    }
#endif
    st_queue_t *worker = &pool->queues[widx];
    size_t cache_cap = atomic_load_explicit(&pool->fiber_cache_cap, memory_order_relaxed);
    if (cache_cap == 0u) {
        st_fiber_free(f);
        return;
    }
    st_fiber_t *old = atomic_exchange_explicit(&worker->spare_fiber, f, memory_order_acq_rel);
    if (!old) {
        atomic_fetch_add_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
        return;
    }
    if (cache_cap > 1u) {
        bool stored = false;
        st_mutex_lock(&worker->mu);
        size_t max_extra = cache_cap - 1u;
        if (worker->extra_fibers_len < max_extra) {
            if (worker->extra_fibers_len == worker->extra_fibers_cap) {
                size_t nc = worker->extra_fibers_cap ? worker->extra_fibers_cap * 2u : 4u;
                if (nc > max_extra) nc = max_extra;
                st_fiber_t **grown = (st_fiber_t **)realloc(worker->extra_fibers, nc * sizeof(*grown));
                if (grown) {
                    worker->extra_fibers = grown;
                    worker->extra_fibers_cap = nc;
                }
            }
            if (worker->extra_fibers_len < worker->extra_fibers_cap) {
                worker->extra_fibers[worker->extra_fibers_len++] = old;
                atomic_fetch_add_explicit(&pool->fiber_cache_count, 1, memory_order_relaxed);
                stored = true;
            }
        }
        st_mutex_unlock(&worker->mu);
        if (stored) return;
    }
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
