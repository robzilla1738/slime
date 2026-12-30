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

uint32_t slime_cap_process_child_spawn(
    uint64_t scope_h,
    const uint8_t *cmd,
    uint64_t cmd_len,
    const uint8_t *args_nul,
    uint64_t args_len,
    uint64_t *out_child_h) {
    uint32_t idx = 0u;
    slime_child_scope_t *sc = acquire_scope(scope_h, &idx);
    if (!sc || !cmd || cmd_len == 0u || !out_child_h) {
        if (sc) release_scope(idx);
        return SLIME_CHILD_ERR_INVALID;
    }
    if (memchr(cmd, '\0', (size_t)cmd_len) != NULL || (args_len > 0u && !args_nul)) {
        release_scope(idx);
        return SLIME_CHILD_ERR_INVALID;
    }
    char *prog = (char *)malloc((size_t)cmd_len + 1u);
    if (!prog) {
        release_scope(idx);
        return SLIME_CHILD_ERR_IO;
    }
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
        release_scope(idx);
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
    uint32_t rc = slime_child_scope_spawn(sc, argv, NULL, -1, -1, -1, out_child_h);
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
#endif
