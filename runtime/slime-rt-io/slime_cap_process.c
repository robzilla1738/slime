/*
 * Generic C11 Process capability bridge (argv, env, typed lifecycle signals,
 * bounded shutdown state, scoped child processes, exit).
 * Zero application policy and zero dependencies on Fs, Net, Store, TLS, or
 * Recorder (unless SLIME_STORE_RECORDING is enabled by the build).
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#elif !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "lifecycle/slime_lifecycle.h"
#ifdef SLIME_HAS_CHILD_SCOPE
#include "lifecycle/slime_child_scope.h"
#include <stdatomic.h>
#if !defined(_WIN32)
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <time.h>
#endif
#endif

#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(_WIN32)
#include <direct.h>
#include <io.h>
#include <windows.h>
#include <shellapi.h>
#define slime_getcwd _getcwd
#else
#include <unistd.h>
#define slime_getcwd getcwd
#endif

static int s_argc = 0;
static char **s_argv = NULL;

#ifdef SLIME_STORE_RECORDING
extern void slime_runtime_record_note_exit(int code);
extern void slime_runtime_record_note_lifecycle(
    const char *reason,
    const char *signal,
    int exit_code,
    uint32_t signal_count,
    uint32_t reload_count,
    int timed_out,
    uint64_t elapsed_ms,
    uint64_t limit_ms,
    uint64_t completed_tasks,
    uint64_t cancelled_tasks);

static void bridge_record_lifecycle(
    const char *reason,
    const char *signal,
    int32_t exit_code,
    uint32_t signal_count,
    uint32_t reload_count,
    uint8_t timed_out,
    uint64_t elapsed_ms,
    uint64_t limit_ms,
    uint64_t completed_tasks,
    uint64_t cancelled_tasks) {
    slime_runtime_record_note_lifecycle(
        reason, signal, (int)exit_code, signal_count, reload_count,
        (int)timed_out, elapsed_ms, limit_ms, completed_tasks, cancelled_tasks);
}

static void note_record_lifecycle(const slime_shutdown_report_t *rep, int32_t exit_code) {
    slime_runtime_record_note_lifecycle(
        slime_lifecycle_reason_name(rep->reason),
        slime_lifecycle_signal_name(rep->signal),
        (int)exit_code,
        rep->signal_count,
        rep->reload_count,
        (int)rep->timed_out,
        rep->elapsed_ns / 1000000ULL,
        rep->limit_ns / 1000000ULL,
        rep->completed_tasks,
        rep->cancelled_tasks);
}
#endif

#ifdef SLIME_HAS_NET
extern void slime_net_v1_set_signal_wake_hook(int (*hook)(void));
extern void slime_net_v1_set_signal_wake_fd(int fd);
static int bridge_signal_wake_hook(void) {
    return (int)slime_lifecycle_has_wake_signal();
}
#endif

#if defined(_WIN32)
static void win_parse_utf8_args(void) {
    int wargc = 0;
    LPWSTR *wargv = CommandLineToArgvW(GetCommandLineW(), &wargc);
    if (!wargv || wargc <= 0) {
        return;
    }
    char **argv = (char **)calloc((size_t)wargc + 1u, sizeof(char *));
    if (!argv) {
        LocalFree(wargv);
        return;
    }
    int ok = 1;
    for (int i = 0; i < wargc; i++) {
        int need = WideCharToMultiByte(CP_UTF8, 0, wargv[i], -1, NULL, 0, NULL, NULL);
        if (need <= 0) { ok = 0; break; }
        char *u = (char *)malloc((size_t)need);
        if (!u || WideCharToMultiByte(CP_UTF8, 0, wargv[i], -1, u, need, NULL, NULL) <= 0) {
            free(u);
            ok = 0;
            break;
        }
        argv[i] = u;
    }
    LocalFree(wargv);
    if (!ok) {
        for (int i = 0; i < wargc; i++) free(argv[i]);
        free(argv);
        return;
    }
    s_argc = wargc;
    s_argv = argv;
}
#endif

void slime_cap_process_init(int argc, char **argv) {
#ifdef SLIME_BINARY_STDIO
    /* Avoid getline consuming data intended for a later binary read. */
    setvbuf(stdin, NULL, _IONBF, 0);
#endif
#if defined(_WIN32)
    win_parse_utf8_args();
    if (!s_argv) {
        s_argc = (argc > 0) ? argc : 0;
        s_argv = argv;
    }
#else
    s_argc = (argc > 0) ? argc : 0;
    s_argv = argv;
#endif
}

uint32_t slime_cap_process_arg_count(void) {
    return (uint32_t)s_argc;
}

uint32_t slime_cap_process_arg(uint32_t idx, const uint8_t **out_ptr, uint64_t *out_len) {
    if (!s_argv || idx >= (uint32_t)s_argc || !s_argv[idx]) {
        if (out_ptr) *out_ptr = NULL;
        if (out_len) *out_len = 0;
        return 1u;
    }
    const char *s = s_argv[idx];
    if (out_ptr) *out_ptr = (const uint8_t *)s;
    if (out_len) *out_len = (uint64_t)strlen(s);
    return 0u;
}

uint32_t slime_cap_process_env(
    const uint8_t *name, uint64_t len, const uint8_t **out_ptr, uint64_t *out_len) {
    if (len > 0 && !name) return 1u;
    char *key = (char *)malloc((size_t)len + 1u);
    if (!key) return 1u;
    if (len > 0) memcpy(key, name, (size_t)len);
    key[len] = '\0';
    const char *val = getenv(key);
    free(key);
    if (!val) {
        if (out_ptr) *out_ptr = NULL;
        if (out_len) *out_len = 0;
        return 1u;
    }
    if (out_ptr) *out_ptr = (const uint8_t *)val;
    if (out_len) *out_len = (uint64_t)strlen(val);
    return 0u;
}

void slime_cap_process_install_signals(uint32_t opts) {
#ifdef SLIME_STORE_RECORDING
    slime_lifecycle_set_record_hook(bridge_record_lifecycle);
#endif
    (void)slime_lifecycle_install(opts);
#ifdef SLIME_HAS_NET
    slime_net_v1_set_signal_wake_hook(bridge_signal_wake_hook);
    slime_net_v1_set_signal_wake_fd(slime_lifecycle_wake_fd());
#endif
}

void slime_cap_process_install_shutdown_signals(void) {
    slime_cap_process_install_signals(0u);
}

uint8_t slime_cap_process_shutdown_requested(void) {
    uint8_t req = slime_lifecycle_shutdown_requested();
#ifdef SLIME_STORE_RECORDING
    if (req) {
        slime_shutdown_report_t rep;
        slime_lifecycle_snapshot(&rep, 0);
        note_record_lifecycle(&rep, rep.exit_code);
    }
#endif
    return req;
}

uint32_t slime_cap_process_poll_signal(void) {
    return slime_lifecycle_poll_signal();
}

uint32_t slime_cap_process_wait_signal(uint64_t timeout_ms) {
    return slime_lifecycle_wait_signal(timeout_ms);
}

uint32_t slime_cap_process_signal_count(uint32_t sig) {
    return slime_lifecycle_signal_count(sig);
}

uint32_t slime_cap_process_shutdown_count(void) {
    return slime_lifecycle_shutdown_count();
}

uint8_t slime_cap_process_shutdown_escalated(void) {
    return slime_lifecycle_shutdown_escalated();
}

uint32_t slime_cap_process_shutdown_reason(void) {
    return slime_lifecycle_exit_reason(0u);
}

uint32_t slime_cap_process_shutdown_phase(void) {
    return slime_lifecycle_phase();
}

void slime_cap_process_set_shutdown_phase(uint32_t phase) {
    slime_lifecycle_set_phase(phase);
}

void slime_cap_process_mark_stopped(
    uint32_t reason,
    int32_t exit_code,
    uint8_t timed_out,
    uint64_t completed,
    uint64_t cancelled) {
    slime_lifecycle_mark_stopped(reason, exit_code, timed_out, completed, cancelled);
}

int32_t slime_cap_process_signal_wake_fd(void) {
    return (int32_t)slime_lifecycle_wake_fd();
}

void slime_cap_process_exit(int32_t code) {
    slime_shutdown_report_t rep;
    slime_lifecycle_snapshot(&rep, 0);
    if (slime_lifecycle_phase() != SLIME_PHASE_STOPPED) {
        slime_lifecycle_mark_stopped(
            rep.reason, code, rep.timed_out, rep.completed_tasks, rep.cancelled_tasks);
    }
#ifdef SLIME_STORE_RECORDING
    note_record_lifecycle(&rep, code);
    slime_runtime_record_note_exit((int)code);
#endif
    exit((int)code);
}

uint32_t slime_cap_process_stdin_readline(uint8_t **out_ptr, uint64_t *out_len) {
    if (out_ptr) *out_ptr = NULL;
    if (out_len) *out_len = 0u;
#if defined(_WIN32)
    size_t cap = 256u;
    size_t len = 0u;
    char *line = (char *)malloc(cap);
    if (!line) return 1u;
    for (;;) {
        int ch = fgetc(stdin);
        if (ch == EOF) {
            if (len == 0u) {
                free(line);
                return 1u;
            }
            break;
        }
        if (len + 1u >= cap) {
            if (cap >= (1u << 24)) {
                free(line);
                return 1u;
            }
            size_t next_cap = cap * 2u;
            char *grown = (char *)realloc(line, next_cap);
            if (!grown) {
                free(line);
                return 1u;
            }
            line = grown;
            cap = next_cap;
        }
        line[len++] = (char)ch;
        if (ch == '\n') break;
    }
    while (len > 0u && (line[len - 1u] == '\n' || line[len - 1u] == '\r')) {
        len--;
    }
    line[len] = '\0';
    if (out_ptr) *out_ptr = (uint8_t *)line;
    else free(line);
    if (out_len) *out_len = (uint64_t)len;
    return 0u;
#else
    char *line = NULL;
    size_t cap = 0u;
    ssize_t n = getline(&line, &cap, stdin);
    if (n < 0) {
        free(line);
        return 1u;
    }
    while (n > 0 && (line[n - 1] == '\n' || line[n - 1] == '\r')) {
        n--;
    }
    if (out_ptr) *out_ptr = (uint8_t *)line;
    else free(line);
    if (out_len) *out_len = (uint64_t)n;
    return 0u;
#endif
}

uint32_t slime_cap_process_current_dir(uint8_t **out_ptr, uint64_t *out_len) {
    if (out_ptr) *out_ptr = NULL;
    if (out_len) *out_len = 0u;
    size_t cap = 256u;
    for (;;) {
        char *buf = (char *)malloc(cap);
        if (!buf) return 1u;
        if (slime_getcwd(buf, cap)) {
            size_t len = strlen(buf);
            if (out_ptr) *out_ptr = (uint8_t *)buf;
            else free(buf);
            if (out_len) *out_len = (uint64_t)len;
            return 0u;
        }
        int err = errno;
        free(buf);
        if (err != ERANGE || cap >= (1u << 20)) return 1u;
        cap *= 2u;
    }
}

void slime_cap_process_free_buf(uint8_t *buf) {
    free(buf);
}

#ifdef SLIME_BINARY_STDIO

/* Read once. Waiting for a full buffer would deadlock request/response pipes. */
uint32_t slime_cap_process_read_bytes(uint64_t limit, uint8_t **data, uint64_t *len) {
    *data = NULL;
    *len = 0;
    if (limit > 1048576) return 14; /* LimitExceeded */
    if (!limit) return 0;
    uint8_t *buf = malloc((size_t)limit);
    if (!buf) return 14;
    long n;
    do {
#if defined(_WIN32)
        n = (long)_read(_fileno(stdin), buf, (unsigned int)limit);
#else
        n = (long)read(STDIN_FILENO, buf, (size_t)limit);
#endif
    } while (n < 0 && errno == EINTR);
    if (n <= 0) {
        free(buf);
        return n < 0 ? 8 : 0;
    }
    *data = buf;
    *len = (uint64_t)n;
    return 0;
}

uint32_t slime_cap_process_write_bytes(const uint8_t *data, uint64_t len) {
    if (len == 0) return 0;
    return fwrite(data, 1, (size_t)len, stdout) == len ? 0 : 8;
}

uint32_t slime_cap_process_flush(void) {
    return fflush(stdout) == 0 ? 0 : 8;
}
#endif

#ifdef SLIME_HAS_CHILD_SCOPE
#define SLIME_MAX_CHILD_SCOPES 64u

typedef struct {
    slime_child_scope_t *scope;
    uint32_t gen;
    uint32_t in_flight;
    uint8_t closing;
} scope_slot_t;

static scope_slot_t s_scopes[SLIME_MAX_CHILD_SCOPES];
static atomic_flag s_scopes_lock = ATOMIC_FLAG_INIT;

static void scopes_lock(void) {
    while (atomic_flag_test_and_set_explicit(&s_scopes_lock, memory_order_acquire)) {}
}

static void scopes_unlock(void) {
    atomic_flag_clear_explicit(&s_scopes_lock, memory_order_release);
}

static uint64_t pack_scope_h(uint32_t slot, uint32_t gen) {
    return ((uint64_t)gen << 32) | (uint64_t)slot;
}

static slime_child_scope_t *acquire_scope(uint64_t h, uint32_t *out_idx) {
    uint32_t slot = (uint32_t)(h & 0xffffffffu);
    uint32_t gen = (uint32_t)(h >> 32);
    if (slot == 0u || slot > SLIME_MAX_CHILD_SCOPES || gen == 0u) return NULL;
    scopes_lock();
    scope_slot_t *s = &s_scopes[slot - 1u];
    if (!s->scope || s->closing || s->gen != gen) {
        scopes_unlock();
        return NULL;
    }
    s->in_flight++;
    slime_child_scope_t *sc = s->scope;
    scopes_unlock();
    if (out_idx) *out_idx = slot - 1u;
    return sc;
}

static void release_scope(uint32_t idx) {
    scopes_lock();
    scope_slot_t *s = &s_scopes[idx];
    if (s->in_flight > 0u) s->in_flight--;
    scopes_unlock();
}

uint32_t slime_cap_process_child_scope_open(uint64_t *out_h) {
    if (!out_h) return SLIME_CHILD_ERR_INVALID;
    *out_h = 0u;
    scopes_lock();
    for (uint32_t i = 0u; i < SLIME_MAX_CHILD_SCOPES; i++) {
        if (!s_scopes[i].scope && !s_scopes[i].closing) {
            slime_child_scope_t *sc = NULL;
            uint32_t rc = slime_child_scope_create(&sc);
            if (rc != SLIME_CHILD_OK) {
                scopes_unlock();
                return rc;
            }
            uint32_t gen = s_scopes[i].gen + 1u;
            if (gen == 0u) gen = 1u;
            s_scopes[i].gen = gen;
            s_scopes[i].scope = sc;
            s_scopes[i].in_flight = 0u;
            s_scopes[i].closing = 0u;
            *out_h = pack_scope_h(i + 1u, gen);
            scopes_unlock();
            return SLIME_CHILD_OK;
        }
    }
    scopes_unlock();
    return 14u; /* LimitExceeded */
}

static uint32_t build_child_argv(
    const uint8_t *cmd,
    uint64_t cmd_len,
    const uint8_t *args_nul,
    uint64_t args_len,
    char **out_prog,
    char ***out_argv,
    char **out_args_copy) {
    if (!cmd || cmd_len == 0u || memchr(cmd, '\0', (size_t)cmd_len) != NULL || (args_len > 0u && !args_nul)) {
        return SLIME_CHILD_ERR_INVALID;
    }
    char *prog = (char *)malloc((size_t)cmd_len + 1u);
    if (!prog) return SLIME_CHILD_ERR_IO;
    memcpy(prog, cmd, (size_t)cmd_len);
    prog[cmd_len] = '\0';

    size_t argc = 1u;
    for (uint64_t i = 0u; i < args_len; i++) {
        if (args_nul[i] == 0u) argc++;
    }
    char **argv = (char **)calloc(argc + 2u, sizeof(char *));
    char *args_copy = args_len > 0u ? (char *)malloc((size_t)args_len + 1u) : NULL;
    if (!argv || (args_len > 0u && !args_copy)) {
        free(prog);
        free(argv);
        free(args_copy);
        return SLIME_CHILD_ERR_IO;
    }
    size_t ai = 0u;
    argv[ai++] = prog;
    if (args_len > 0u) {
        memcpy(args_copy, args_nul, (size_t)args_len);
        args_copy[args_len] = '\0';
        size_t pos = 0u;
        while (pos < (size_t)args_len) {
            size_t slen = strlen(args_copy + pos);
            if (slen > 0u || pos + 1u < (size_t)args_len) {
                argv[ai++] = args_copy + pos;
            }
            pos += slen + 1u;
        }
    }
    argv[ai] = NULL;
    *out_prog = prog;
    *out_argv = argv;
    *out_args_copy = args_copy;
    return SLIME_CHILD_OK;
}

uint32_t slime_cap_process_child_spawn(
    uint64_t scope_h,
    const uint8_t *cmd,
    uint64_t cmd_len,
    const uint8_t *args_nul,
    uint64_t args_len,
    uint64_t *out_child_h) {
    uint32_t idx = 0u;
    slime_child_scope_t *sc = acquire_scope(scope_h, &idx);
    if (!sc || !out_child_h) {
        if (sc) release_scope(idx);
        return SLIME_CHILD_ERR_INVALID;
    }
    char *prog = NULL;
    char **argv = NULL;
    char *args_copy = NULL;
    uint32_t rc = build_child_argv(cmd, cmd_len, args_nul, args_len, &prog, &argv, &args_copy);
    if (rc == SLIME_CHILD_OK) {
        rc = slime_child_scope_spawn(sc, argv, NULL, -1, -1, -1, out_child_h);
    }
    free(prog);
    free(argv);
    free(args_copy);
    release_scope(idx);
    return rc;
}

uint32_t slime_cap_process_child_wait(
    uint64_t scope_h, uint64_t child_h, uint64_t timeout_ms, int32_t *out_code) {
    uint32_t idx = 0u;
    slime_child_scope_t *sc = acquire_scope(scope_h, &idx);
    if (!sc) return SLIME_CHILD_ERR_NOT_FOUND;
    uint32_t rc = slime_child_scope_wait(sc, child_h, timeout_ms, out_code);
    release_scope(idx);
    return rc;
}

uint32_t slime_cap_process_child_kill(
    uint64_t scope_h, uint64_t child_h, uint64_t grace_ms) {
    uint32_t idx = 0u;
    slime_child_scope_t *sc = acquire_scope(scope_h, &idx);
    if (!sc) return SLIME_CHILD_ERR_NOT_FOUND;
    uint32_t rc = slime_child_scope_kill(sc, child_h, grace_ms);
    release_scope(idx);
    return rc;
}

uint32_t slime_cap_process_child_scope_close(uint64_t scope_h, uint64_t grace_ms) {
    uint32_t slot = (uint32_t)(scope_h & 0xffffffffu);
    uint32_t gen = (uint32_t)(scope_h >> 32);
    if (slot == 0u || slot > SLIME_MAX_CHILD_SCOPES || gen == 0u) return SLIME_CHILD_ERR_NOT_FOUND;
    slime_child_scope_t *sc = NULL;
    scopes_lock();
    scope_slot_t *s = &s_scopes[slot - 1u];
    if (!s->scope || s->closing || s->gen != gen) {
        scopes_unlock();
        return SLIME_CHILD_ERR_NOT_FOUND;
    }
    s->closing = 1u;
    sc = s->scope;
    /* Take a ref so cancel_all completes while sc is guaranteed live. */
    s->in_flight++;
    scopes_unlock();

    slime_child_scope_cancel_all(sc, grace_ms);

    slime_child_scope_t *to_free = NULL;
    scopes_lock();
    if (s->in_flight > 0u) s->in_flight--;
    while (s->in_flight > 0u) {
        scopes_unlock();
#if defined(_WIN32)
        Sleep(1u);
#else
        struct timespec ts = { 0, 1000000L };
        (void)nanosleep(&ts, NULL);
#endif
        scopes_lock();
    }
    to_free = s->scope;
    s->scope = NULL;
    s->closing = 0u;
    scopes_unlock();
    if (to_free) slime_child_scope_destroy(to_free, 0u);
    return SLIME_CHILD_OK;
}

#define SLIME_MAX_CHILD_PIPES 256u

typedef struct {
    uint8_t used;
    uint32_t gen;
    int32_t exit_code;
    uint8_t *stdout_buf;
    uint64_t stdout_len;
    uint8_t *stderr_buf;
    uint64_t stderr_len;
} pipe_slot_t;

static pipe_slot_t s_pipes[SLIME_MAX_CHILD_PIPES];
static atomic_flag s_pipes_lock = ATOMIC_FLAG_INIT;

static void pipes_lock(void) {
    while (atomic_flag_test_and_set_explicit(&s_pipes_lock, memory_order_acquire)) {}
}

static void pipes_unlock(void) {
    atomic_flag_clear_explicit(&s_pipes_lock, memory_order_release);
}

#if !defined(_WIN32)
static uint64_t pipe_now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000L);
}

static int make_pipe_pair(int p[2]) {
    if (pipe(p) != 0) return -1;
    (void)fcntl(p[0], F_SETFD, FD_CLOEXEC);
    (void)fcntl(p[1], F_SETFD, FD_CLOEXEC);
    return 0;
}

static int append_pipe_bytes(uint8_t **buf, uint64_t *len, uint64_t *cap, const uint8_t *src, size_t n, uint64_t max_bytes) {
    if ((uint64_t)n > max_bytes || *len > max_bytes - (uint64_t)n) return 14;
    uint64_t need = *len + (uint64_t)n;
    if (need > *cap) {
        uint64_t ncap = (*cap == 0u) ? 4096u : (*cap * 2u);
        if (ncap < need) ncap = need;
        if (ncap > max_bytes) ncap = max_bytes;
        uint8_t *nb = (uint8_t *)realloc(*buf, (size_t)ncap);
        if (!nb) return SLIME_CHILD_ERR_IO;
        *buf = nb;
        *cap = ncap;
    }
    memcpy(*buf + *len, src, n);
    *len = need;
    return 0;
}
#endif

static uint32_t store_pipe_result(int32_t code, uint8_t *ob, uint64_t ol, uint8_t *eb, uint64_t el, uint64_t *out_h) {
    pipes_lock();
    for (uint32_t i = 0u; i < SLIME_MAX_CHILD_PIPES; i++) {
        if (!s_pipes[i].used) {
            uint32_t gen = s_pipes[i].gen + 1u;
            if (gen == 0u) gen = 1u;
            s_pipes[i].used = 1u;
            s_pipes[i].gen = gen;
            s_pipes[i].exit_code = code;
            s_pipes[i].stdout_buf = ob;
            s_pipes[i].stdout_len = ol;
            s_pipes[i].stderr_buf = eb;
            s_pipes[i].stderr_len = el;
            *out_h = pack_scope_h(i + 1u, gen);
            pipes_unlock();
            return SLIME_CHILD_OK;
        }
    }
    pipes_unlock();
    free(ob);
    free(eb);
    return 14u;
}

uint32_t slime_cap_process_child_run_piped(
    uint64_t scope_h,
    const uint8_t *cmd,
    uint64_t cmd_len,
    const uint8_t *args_nul,
    uint64_t args_len,
    const uint8_t *stdin_ptr,
    uint64_t stdin_len,
    uint64_t timeout_ms,
    uint64_t max_bytes,
    uint64_t *out_pipe_h) {
    if (!out_pipe_h) return SLIME_CHILD_ERR_INVALID;
    *out_pipe_h = 0u;
#if defined(_WIN32)
    (void)scope_h; (void)cmd; (void)cmd_len; (void)args_nul; (void)args_len;
    (void)stdin_ptr; (void)stdin_len; (void)timeout_ms; (void)max_bytes;
    return 10u; /* NotSupported */
#else
    if ((stdin_len > 0u && !stdin_ptr) || max_bytes == 0u) return SLIME_CHILD_ERR_INVALID;
    uint32_t idx = 0u;
    slime_child_scope_t *sc = acquire_scope(scope_h, &idx);
    if (!sc) return SLIME_CHILD_ERR_NOT_FOUND;
    char *prog = NULL;
    char **argv = NULL;
    char *args_copy = NULL;
    uint32_t rc = build_child_argv(cmd, cmd_len, args_nul, args_len, &prog, &argv, &args_copy);
    if (rc != SLIME_CHILD_OK) {
        release_scope(idx);
        return rc;
    }
    int in_p[2] = { -1, -1 }, out_p[2] = { -1, -1 }, err_p[2] = { -1, -1 };
    if (make_pipe_pair(in_p) != 0 || make_pipe_pair(out_p) != 0 || make_pipe_pair(err_p) != 0) {
        if (in_p[0] >= 0) { close(in_p[0]); close(in_p[1]); }
        if (out_p[0] >= 0) { close(out_p[0]); close(out_p[1]); }
        if (err_p[0] >= 0) { close(err_p[0]); close(err_p[1]); }
        free(prog); free(argv); free(args_copy);
        release_scope(idx);
        return SLIME_CHILD_ERR_IO;
    }
    uint64_t child_h = 0u;
    rc = slime_child_scope_spawn(sc, argv, NULL, in_p[0], out_p[1], err_p[1], &child_h);
    close(in_p[0]); close(out_p[1]); close(err_p[1]);
    free(prog); free(argv); free(args_copy);
    if (rc != SLIME_CHILD_OK) {
        close(in_p[1]); close(out_p[0]); close(err_p[0]);
        release_scope(idx);
        return rc;
    }
    int fd_in = (stdin_len > 0u) ? in_p[1] : -1;
    if (fd_in < 0) close(in_p[1]);
    int fd_out = out_p[0], fd_err = err_p[0];
    if (fd_in >= 0) (void)fcntl(fd_in, F_SETFL, fcntl(fd_in, F_GETFL, 0) | O_NONBLOCK);
    (void)fcntl(fd_out, F_SETFL, fcntl(fd_out, F_GETFL, 0) | O_NONBLOCK);
    (void)fcntl(fd_err, F_SETFL, fcntl(fd_err, F_GETFL, 0) | O_NONBLOCK);

    sigset_t pipe_set, old_set;
    sigemptyset(&pipe_set);
    sigaddset(&pipe_set, SIGPIPE);
    (void)pthread_sigmask(SIG_BLOCK, &pipe_set, &old_set);
    int had_sigpipe = sigismember(&old_set, SIGPIPE);

    uint64_t start_ms = pipe_now_ms();
    uint64_t dl_ms = (timeout_ms == UINT64_MAX || timeout_ms > UINT64_MAX - start_ms) ? UINT64_MAX : (start_ms + timeout_ms);
    uint8_t *ob = NULL, *eb = NULL;
    uint64_t ol = 0u, oc = 0u, el = 0u, ec = 0u, in_off = 0u;
    int saw_epipe = 0, limit_hit = 0, timed_out = 0;
    uint8_t chunk[16384];

    while (fd_in >= 0 || fd_out >= 0 || fd_err >= 0) {
        int wait_ms = -1;
        if (dl_ms != UINT64_MAX) {
            uint64_t now = pipe_now_ms();
            if (now >= dl_ms) { timed_out = 1; break; }
            uint64_t rem = dl_ms - now;
            wait_ms = (rem > 2147483647ULL) ? 2147483647 : (int)rem;
        }
        struct pollfd fds[3];
        int kinds[3], nf = 0;
        if (fd_in >= 0) { fds[nf].fd = fd_in; fds[nf].events = POLLOUT; fds[nf].revents = 0; kinds[nf++] = 0; }
        if (fd_out >= 0) { fds[nf].fd = fd_out; fds[nf].events = POLLIN; fds[nf].revents = 0; kinds[nf++] = 1; }
        if (fd_err >= 0) { fds[nf].fd = fd_err; fds[nf].events = POLLIN; fds[nf].revents = 0; kinds[nf++] = 2; }
        int pr = poll(fds, (nfds_t)nf, wait_ms);
        if (pr < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (pr == 0) { timed_out = 1; break; }
        for (int i = 0; i < nf; i++) {
            short re = fds[i].revents;
            if (!re) continue;
            if (kinds[i] == 0) {
                size_t left = (size_t)(stdin_len - in_off);
                ssize_t w = write(fd_in, stdin_ptr + in_off, left);
                if (w > 0) {
                    in_off += (uint64_t)w;
                    if (in_off == stdin_len) { close(fd_in); fd_in = -1; }
                } else if (w < 0 && (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR)) {
                    continue;
                } else {
                    if (w < 0 && errno == EPIPE) saw_epipe = 1;
                    close(fd_in); fd_in = -1;
                }
            } else {
                int *fdp = (kinds[i] == 1) ? &fd_out : &fd_err;
                uint8_t **bp = (kinds[i] == 1) ? &ob : &eb;
                uint64_t *lp = (kinds[i] == 1) ? &ol : &el;
                uint64_t *cp = (kinds[i] == 1) ? &oc : &ec;
                for (;;) {
                    ssize_t r = read(*fdp, chunk, sizeof(chunk));
                    if (r > 0) {
                        if (append_pipe_bytes(bp, lp, cp, chunk, (size_t)r, max_bytes) != 0) {
                            limit_hit = 1;
                            break;
                        }
                    } else if (r == 0) {
                        close(*fdp); *fdp = -1; break;
                    } else if (errno == EAGAIN || errno == EWOULDBLOCK) {
                        break;
                    } else if (errno != EINTR) {
                        close(*fdp); *fdp = -1; break;
                    }
                }
                if (limit_hit) break;
            }
        }
        if (limit_hit) break;
    }
    if (saw_epipe && !had_sigpipe) {
#if defined(__linux__)
        struct timespec zero = { 0, 0 };
        (void)sigtimedwait(&pipe_set, NULL, &zero);
#else
        sigset_t pend;
        if (sigpending(&pend) == 0 && sigismember(&pend, SIGPIPE)) {
            int sig = 0;
            (void)sigwait(&pipe_set, &sig);
        }
#endif
    }
    (void)pthread_sigmask(SIG_SETMASK, &old_set, NULL);
    if (fd_in >= 0) close(fd_in);
    if (fd_out >= 0) close(fd_out);
    if (fd_err >= 0) close(fd_err);

    if (timed_out || limit_hit) {
        (void)slime_child_scope_kill(sc, child_h, 50u);
        free(ob); free(eb);
        release_scope(idx);
        return timed_out ? SLIME_CHILD_ERR_TIMED_OUT : 14u;
    }
    uint64_t rem_ms = UINT64_MAX;
    if (dl_ms != UINT64_MAX) {
        uint64_t now = pipe_now_ms();
        rem_ms = (now >= dl_ms) ? 0u : (dl_ms - now);
    }
    int32_t exit_code = 0;
    rc = slime_child_scope_wait(sc, child_h, rem_ms, &exit_code);
    if (rc != SLIME_CHILD_OK) {
        (void)slime_child_scope_kill(sc, child_h, 50u);
        free(ob); free(eb);
        release_scope(idx);
        return rc;
    }
    release_scope(idx);
    return store_pipe_result(exit_code, ob, ol, eb, el, out_pipe_h);
#endif
}

static pipe_slot_t *find_pipe(uint64_t h) {
    uint32_t slot = (uint32_t)(h & 0xffffffffu);
    uint32_t gen = (uint32_t)(h >> 32);
    if (slot == 0u || slot > SLIME_MAX_CHILD_PIPES || gen == 0u) return NULL;
    pipe_slot_t *p = &s_pipes[slot - 1u];
    return (p->used && p->gen == gen) ? p : NULL;
}

int32_t slime_cap_process_child_pipe_exit_code(uint64_t h) {
    pipes_lock();
    pipe_slot_t *p = find_pipe(h);
    int32_t code = p ? p->exit_code : -1;
    pipes_unlock();
    return code;
}

void slime_cap_process_child_pipe_stdout(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len) {
    if (!out_ptr || !out_len) return;
    pipes_lock();
    pipe_slot_t *p = find_pipe(h);
    *out_ptr = (p && p->stdout_buf) ? p->stdout_buf : NULL;
    *out_len = p ? p->stdout_len : 0u;
    pipes_unlock();
}

void slime_cap_process_child_pipe_stderr(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len) {
    if (!out_ptr || !out_len) return;
    pipes_lock();
    pipe_slot_t *p = find_pipe(h);
    *out_ptr = (p && p->stderr_buf) ? p->stderr_buf : NULL;
    *out_len = p ? p->stderr_len : 0u;
    pipes_unlock();
}

uint32_t slime_cap_process_child_pipe_free(uint64_t h) {
    pipes_lock();
    pipe_slot_t *p = find_pipe(h);
    if (!p) {
        pipes_unlock();
        return SLIME_CHILD_ERR_NOT_FOUND;
    }
    uint8_t *ob = p->stdout_buf;
    uint8_t *eb = p->stderr_buf;
    p->stdout_buf = NULL;
    p->stderr_buf = NULL;
    p->stdout_len = 0u;
    p->stderr_len = 0u;
    p->used = 0u;
    pipes_unlock();
    free(ob);
    free(eb);
    return SLIME_CHILD_OK;
}
#endif
