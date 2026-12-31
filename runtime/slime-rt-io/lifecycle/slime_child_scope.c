#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#elif !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_child_scope.h"

#include <errno.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>

typedef struct {
    uint64_t id;
    HANDLE proc;
    DWORD pid;
    int alive;
    int32_t exit_code;
} child_entry_t;

struct slime_child_scope {
    CRITICAL_SECTION mu;
    HANDLE job;
    child_entry_t *items;
    size_t len;
    size_t cap;
    uint64_t next_id;
};

static LPWSTR utf8_to_wide(const char *s) {
    if (!s) return NULL;
    int need = MultiByteToWideChar(CP_UTF8, 0, s, -1, NULL, 0);
    if (need <= 0) return NULL;
    LPWSTR out = (LPWSTR)malloc((size_t)need * sizeof(WCHAR));
    if (!out) return NULL;
    if (MultiByteToWideChar(CP_UTF8, 0, s, -1, out, need) <= 0) {
        free(out);
        return NULL;
    }
    return out;
}

static int append_wch(LPWSTR *buf, size_t *len, size_t *cap, WCHAR ch) {
    if (*len + 1u >= *cap) {
        size_t ncap = (*cap == 0u) ? 128u : (*cap * 2u);
        LPWSTR nb = (LPWSTR)realloc(*buf, ncap * sizeof(WCHAR));
        if (!nb) return -1;
        *buf = nb;
        *cap = ncap;
    }
    (*buf)[(*len)++] = ch;
    (*buf)[*len] = L'\0';
    return 0;
}

/* Quote one Windows argv element using CommandLineToArgvW rules. */
static int append_quoted_arg(LPWSTR *buf, size_t *len, size_t *cap, const char *arg) {
    LPWSTR w = utf8_to_wide(arg);
    if (!w) return -1;
    if (*len > 0u && append_wch(buf, len, cap, L' ') != 0) { free(w); return -1; }
    int need_quotes = (w[0] == L'\0');
    for (size_t i = 0; w[i] != L'\0'; i++) {
        if (w[i] == L' ' || w[i] == L'\t' || w[i] == L'\n' || w[i] == L'\v' || w[i] == L'"') {
            need_quotes = 1;
            break;
        }
    }
    if (!need_quotes) {
        for (size_t i = 0; w[i] != L'\0'; i++) {
            if (append_wch(buf, len, cap, w[i]) != 0) { free(w); return -1; }
        }
        free(w);
        return 0;
    }
    if (append_wch(buf, len, cap, L'"') != 0) { free(w); return -1; }
    size_t backslashes = 0u;
    for (size_t i = 0; w[i] != L'\0'; i++) {
        if (w[i] == L'\\') {
            backslashes++;
        } else if (w[i] == L'"') {
            for (size_t b = 0; b < backslashes * 2u + 1u; b++) {
                if (append_wch(buf, len, cap, L'\\') != 0) { free(w); return -1; }
            }
            if (append_wch(buf, len, cap, L'"') != 0) { free(w); return -1; }
            backslashes = 0u;
        } else {
            for (size_t b = 0; b < backslashes; b++) {
                if (append_wch(buf, len, cap, L'\\') != 0) { free(w); return -1; }
            }
            backslashes = 0u;
            if (append_wch(buf, len, cap, w[i]) != 0) { free(w); return -1; }
        }
    }
    for (size_t b = 0; b < backslashes * 2u; b++) {
        if (append_wch(buf, len, cap, L'\\') != 0) { free(w); return -1; }
    }
    int rc = append_wch(buf, len, cap, L'"');
    free(w);
    return rc;
}

static child_entry_t *find_child(slime_child_scope_t *scope, uint64_t child_id) {
    if (!scope || child_id == 0u) return NULL;
    for (size_t i = 0; i < scope->len; i++) {
        if (scope->items[i].id == child_id) return &scope->items[i];
    }
    return NULL;
}

uint32_t slime_child_scope_create(slime_child_scope_t **out_scope) {
    if (!out_scope) return SLIME_CHILD_ERR_INVALID;
    *out_scope = NULL;
    slime_child_scope_t *sc = (slime_child_scope_t *)calloc(1u, sizeof(*sc));
    if (!sc) return SLIME_CHILD_ERR_IO;
    HANDLE job = CreateJobObjectW(NULL, NULL);
    if (!job) {
        free(sc);
        return SLIME_CHILD_ERR_IO;
    }
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION info;
    memset(&info, 0, sizeof(info));
    /* Terminate entire process tree when the scope closes OR parent dies abruptly. */
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if (!SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info, sizeof(info))) {
        CloseHandle(job);
        free(sc);
        return SLIME_CHILD_ERR_IO;
    }
    InitializeCriticalSection(&sc->mu);
    sc->job = job;
    sc->next_id = 1u;
    *out_scope = sc;
    return SLIME_CHILD_OK;
}

uint64_t slime_child_scope_now_ms(void) { return (uint64_t)GetTickCount64(); }

int slime_child_scope_make_pipe(int fds[2], int nonblock) {
    (void)fds;
    (void)nonblock;
    return -1;
}

uint32_t slime_child_scope_spawn(
    slime_child_scope_t *scope,
    char *const argv[],
    char *const envp[],
    int in_fd,
    int out_fd,
    int err_fd,
    uint64_t *out_child_id) {
    (void)in_fd;
    (void)out_fd;
    (void)err_fd;
    if (!scope || !argv || !argv[0] || !argv[0][0] || !out_child_id) {
        return SLIME_CHILD_ERR_INVALID;
    }
    *out_child_id = 0u;

    LPWSTR cmdline = NULL;
    size_t cl_len = 0u, cl_cap = 0u;
    for (size_t i = 0; argv[i] != NULL; i++) {
        if (append_quoted_arg(&cmdline, &cl_len, &cl_cap, argv[i]) != 0) {
            free(cmdline);
            return SLIME_CHILD_ERR_IO;
        }
    }

    LPWSTR env_block = NULL;
    if (envp) {
        size_t e_len = 0u, e_cap = 0u;
        for (size_t i = 0; envp[i] != NULL; i++) {
            LPWSTR w = utf8_to_wide(envp[i]);
            if (!w) { free(cmdline); free(env_block); return SLIME_CHILD_ERR_IO; }
            for (size_t k = 0; w[k] != L'\0'; k++) {
                if (append_wch(&env_block, &e_len, &e_cap, w[k]) != 0) {
                    free(w); free(cmdline); free(env_block); return SLIME_CHILD_ERR_IO;
                }
            }
            free(w);
            if (append_wch(&env_block, &e_len, &e_cap, L'\0') != 0) {
                free(cmdline); free(env_block); return SLIME_CHILD_ERR_IO;
            }
        }
        if (append_wch(&env_block, &e_len, &e_cap, L'\0') != 0) {
            free(cmdline); free(env_block); return SLIME_CHILD_ERR_IO;
        }
    }

    STARTUPINFOW si;
    PROCESS_INFORMATION pi;
    memset(&si, 0, sizeof(si));
    memset(&pi, 0, sizeof(pi));
    si.cb = sizeof(si);
    DWORD flags = CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP | (env_block ? CREATE_UNICODE_ENVIRONMENT : 0u);
    BOOL ok = CreateProcessW(NULL, cmdline, NULL, NULL, FALSE, flags, env_block, NULL, &si, &pi);
    free(cmdline);
    free(env_block);
    if (!ok) return SLIME_CHILD_ERR_IO;

    /* Assign to kill-on-close Job Object BEFORE resuming the child's main thread. */
    if (!AssignProcessToJobObject(scope->job, pi.hProcess)) {
        (void)TerminateProcess(pi.hProcess, 137u);
        (void)WaitForSingleObject(pi.hProcess, 2000u);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        return SLIME_CHILD_ERR_IO;
    }

    EnterCriticalSection(&scope->mu);
    if (scope->len == scope->cap) {
        size_t ncap = scope->cap ? (scope->cap * 2u) : 8u;
        child_entry_t *ni = (child_entry_t *)realloc(scope->items, ncap * sizeof(*ni));
        if (!ni) {
            LeaveCriticalSection(&scope->mu);
            (void)TerminateProcess(pi.hProcess, 137u);
            (void)WaitForSingleObject(pi.hProcess, 2000u);
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
            return SLIME_CHILD_ERR_IO;
        }
        scope->items = ni;
        scope->cap = ncap;
    }

    (void)ResumeThread(pi.hThread);
    CloseHandle(pi.hThread);

    uint64_t id = scope->next_id++;
    if (id == 0u) id = scope->next_id++;
    child_entry_t *e = &scope->items[scope->len++];
    e->id = id;
    e->proc = pi.hProcess;
    e->pid = pi.dwProcessId;
    e->alive = 1;
    e->exit_code = 0;
    *out_child_id = id;
    LeaveCriticalSection(&scope->mu);
    return SLIME_CHILD_OK;
}

uint32_t slime_child_scope_wait(
    slime_child_scope_t *scope,
    uint64_t child_id,
    uint64_t timeout_ms,
    int32_t *out_exit_code) {
    if (!scope) return SLIME_CHILD_ERR_NOT_FOUND;
    EnterCriticalSection(&scope->mu);
    child_entry_t *e = find_child(scope, child_id);
    if (!e) { LeaveCriticalSection(&scope->mu); return SLIME_CHILD_ERR_NOT_FOUND; }
    if (!e->alive) {
        if (out_exit_code) *out_exit_code = e->exit_code;
        LeaveCriticalSection(&scope->mu);
        return SLIME_CHILD_OK;
    }
    HANDLE h = NULL;
    if (!DuplicateHandle(GetCurrentProcess(), e->proc, GetCurrentProcess(), &h, 0, FALSE, DUPLICATE_SAME_ACCESS)) {
        LeaveCriticalSection(&scope->mu);
        return SLIME_CHILD_ERR_IO;
    }
    LeaveCriticalSection(&scope->mu);
    DWORD wms = (timeout_ms == UINT64_MAX) ? INFINITE : (timeout_ms > 0xfffffffeULL ? 0xfffffffeU : (DWORD)timeout_ms);
    DWORD wr = WaitForSingleObject(h, wms);
    if (wr == WAIT_TIMEOUT) { CloseHandle(h); return SLIME_CHILD_ERR_TIMED_OUT; }
    if (wr != WAIT_OBJECT_0) { CloseHandle(h); return SLIME_CHILD_ERR_IO; }
    DWORD code = 0u;
    (void)GetExitCodeProcess(h, &code);
    CloseHandle(h);
    EnterCriticalSection(&scope->mu);
    e = find_child(scope, child_id);
    if (e && e->alive) {
        e->exit_code = (int32_t)code;
        e->alive = 0;
        if (e->proc) { CloseHandle(e->proc); e->proc = NULL; }
    }
    int32_t final_code = e ? e->exit_code : (int32_t)code;
    LeaveCriticalSection(&scope->mu);
    if (out_exit_code) *out_exit_code = final_code;
    return SLIME_CHILD_OK;
}

uint32_t slime_child_scope_kill(
    slime_child_scope_t *scope,
    uint64_t child_id,
    uint64_t grace_ms) {
    if (!scope) return SLIME_CHILD_ERR_NOT_FOUND;
    EnterCriticalSection(&scope->mu);
    child_entry_t *e = find_child(scope, child_id);
    if (!e) { LeaveCriticalSection(&scope->mu); return SLIME_CHILD_ERR_NOT_FOUND; }
    if (!e->alive) { LeaveCriticalSection(&scope->mu); return SLIME_CHILD_OK; }
    DWORD pid = e->pid;
    HANDLE h = NULL;
    if (!DuplicateHandle(GetCurrentProcess(), e->proc, GetCurrentProcess(), &h, 0, FALSE, DUPLICATE_SAME_ACCESS)) {
        LeaveCriticalSection(&scope->mu);
        return SLIME_CHILD_ERR_IO;
    }
    LeaveCriticalSection(&scope->mu);
    DWORD code = 137u;
    if (grace_ms > 0u) {
        (void)GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid);
        DWORD wr = WaitForSingleObject(h, grace_ms > 0xfffffffeULL ? 0xfffffffeU : (DWORD)grace_ms);
        if (wr == WAIT_OBJECT_0) {
            (void)GetExitCodeProcess(h, &code);
            CloseHandle(h);
            EnterCriticalSection(&scope->mu);
            e = find_child(scope, child_id);
            if (e && e->alive) {
                e->exit_code = (int32_t)code;
                e->alive = 0;
                if (e->proc) { CloseHandle(e->proc); e->proc = NULL; }
            }
            LeaveCriticalSection(&scope->mu);
            return SLIME_CHILD_OK;
        }
    }
    (void)TerminateProcess(h, 137u);
    (void)WaitForSingleObject(h, 5000u);
    CloseHandle(h);
    EnterCriticalSection(&scope->mu);
    e = find_child(scope, child_id);
    if (e && e->alive) {
        e->exit_code = 137;
        e->alive = 0;
        if (e->proc) { CloseHandle(e->proc); e->proc = NULL; }
    }
    LeaveCriticalSection(&scope->mu);
    return SLIME_CHILD_OK;
}

void slime_child_scope_cancel_all(slime_child_scope_t *scope, uint64_t grace_ms) {
    if (!scope) return;
    EnterCriticalSection(&scope->mu);
    if (grace_ms > 0u) {
        for (size_t i = 0; i < scope->len; i++) {
            if (scope->items[i].alive) {
                (void)GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, scope->items[i].pid);
            }
        }
        ULONGLONG start = GetTickCount64();
        ULONGLONG lim = grace_ms > 0xfffffffeULL ? 0xfffffffeULL : (ULONGLONG)grace_ms;
        for (size_t i = 0; i < scope->len; i++) {
            if (!scope->items[i].alive || !scope->items[i].proc) continue;
            ULONGLONG el = GetTickCount64() - start;
            DWORD rem = (el >= lim) ? 0u : (DWORD)(lim - el);
            if (WaitForSingleObject(scope->items[i].proc, rem) == WAIT_OBJECT_0) {
                DWORD code = 0u;
                (void)GetExitCodeProcess(scope->items[i].proc, &code);
                scope->items[i].exit_code = (int32_t)code;
                scope->items[i].alive = 0;
                CloseHandle(scope->items[i].proc);
                scope->items[i].proc = NULL;
            }
        }
    }
    if (scope->job) {
        (void)TerminateJobObject(scope->job, 137u);
    }
    LeaveCriticalSection(&scope->mu);
}

void slime_child_scope_destroy(slime_child_scope_t *scope, uint64_t grace_ms) {
    if (!scope) return;
    slime_child_scope_cancel_all(scope, grace_ms);
    if (scope->job) {
        CloseHandle(scope->job);
        scope->job = NULL;
    }
    for (size_t i = 0; i < scope->len; i++) {
        if (scope->items[i].proc) {
            (void)WaitForSingleObject(scope->items[i].proc, 5000u);
            CloseHandle(scope->items[i].proc);
        }
    }
    DeleteCriticalSection(&scope->mu);
    free(scope->items);
    free(scope);
}

uint64_t slime_child_scope_pid(slime_child_scope_t *scope, uint64_t child_id) {
    if (!scope) return 0u;
    EnterCriticalSection(&scope->mu);
    child_entry_t *e = find_child(scope, child_id);
    uint64_t pid = (!e || !e->alive) ? 0u : (uint64_t)e->pid;
    LeaveCriticalSection(&scope->mu);
    return pid;
}

#else /* POSIX (Linux & macOS) */

#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#if defined(__linux__)
#include <sys/prctl.h>
#endif

extern char **environ;

typedef struct {
    uint64_t id;
    pid_t guardian_pid;
    pid_t child_pid;
    int death_wr;
    int alive;
    int reaping;
    int32_t exit_code;
} child_entry_t;

struct slime_child_scope {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    child_entry_t *items;
    size_t len;
    size_t cap;
    uint64_t next_id;
};

static volatile sig_atomic_t g_sigchld_wr = -1;

static void guardian_on_sigchld(int sig) {
    (void)sig;
    int fd = (int)g_sigchld_wr;
    if (fd >= 0) {
        int saved = errno;
        unsigned char b = 1u;
        ssize_t n;
        do {
            n = write(fd, &b, 1u);
        } while (n < 0 && errno == EINTR);
        errno = saved;
    }
}

static uint64_t posix_now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0u;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static int make_cloexec_pipe(int fds[2], int nonblock) {
#if defined(__linux__)
    int flags = O_CLOEXEC | (nonblock ? O_NONBLOCK : 0);
    return pipe2(fds, flags);
#else
    if (pipe(fds) != 0) return -1;
    for (int i = 0; i < 2; i++) {
        int fdfl = fcntl(fds[i], F_GETFD, 0);
        if (fdfl < 0 || fcntl(fds[i], F_SETFD, fdfl | FD_CLOEXEC) < 0) {
            close(fds[0]);
            close(fds[1]);
            return -1;
        }
        if (nonblock) {
            int fl = fcntl(fds[i], F_GETFL, 0);
            if (fl < 0 || fcntl(fds[i], F_SETFL, fl | O_NONBLOCK) < 0) {
                close(fds[0]);
                close(fds[1]);
                return -1;
            }
        }
    }
    return 0;
#endif
}

uint64_t slime_child_scope_now_ms(void) { return posix_now_ns() / 1000000ULL; }

int slime_child_scope_make_pipe(int fds[2], int nonblock) {
    return make_cloexec_pipe(fds, nonblock);
}

static int make_death_socketpair(int fds[2]) {
#if defined(__linux__) && defined(SOCK_CLOEXEC)
    if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, fds) != 0) return -1;
    return 0;
#else
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, fds) != 0) return -1;
    for (int i = 0; i < 2; i++) {
        int fdfl = fcntl(fds[i], F_GETFD, 0);
        if (fdfl < 0 || fcntl(fds[i], F_SETFD, fdfl | FD_CLOEXEC) < 0) {
            close(fds[0]);
            close(fds[1]);
            return -1;
        }
#if defined(SO_NOSIGPIPE)
        int one = 1;
        (void)setsockopt(fds[i], SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one));
#endif
    }
    return 0;
#endif
}

static void send_death_cmd(int fd, unsigned char op, uint64_t grace_ms) {
    unsigned char cmd[9];
    cmd[0] = op;
    memcpy(cmd + 1, &grace_ms, sizeof(grace_ms));
    size_t done = 0u;
    int flags = 0;
#if defined(MSG_NOSIGNAL)
    flags = MSG_NOSIGNAL;
#endif
    while (done < sizeof(cmd)) {
        ssize_t w = send(fd, cmd + done, sizeof(cmd) - done, flags);
        if (w < 0) {
            if (errno == EINTR) continue;
            return;
        }
        if (w == 0) return;
        done += (size_t)w;
    }
}

static void close_inherited_fds(int keep0, int keep1, int keep2, int keep3, int keep4) {
    struct rlimit rl;
    long max_fd = 4096L;
    if (getrlimit(RLIMIT_NOFILE, &rl) == 0 && rl.rlim_cur != RLIM_INFINITY && (long)rl.rlim_cur > 0L) {
        if ((long)rl.rlim_cur < max_fd) max_fd = (long)rl.rlim_cur;
    }
    for (int fd = 3; fd < (int)max_fd; fd++) {
        if (fd == keep0 || fd == keep1 || fd == keep2 || fd == keep3 || fd == keep4) continue;
        (void)close(fd);
    }
}

static void install_stdio_fds(int in_fd, int out_fd, int err_fd) {
    int src[3] = { in_fd, out_fd, err_fd };
    int tmp[3] = { -1, -1, -1 };
    for (int i = 0; i < 3; i++) {
        if (src[i] < 0) continue;
        int t = fcntl(src[i], F_DUPFD_CLOEXEC, 3);
        if (t >= 0) tmp[i] = t;
    }
    for (int i = 0; i < 3; i++) {
        if (tmp[i] >= 0) {
            (void)dup2(tmp[i], i);
            close(tmp[i]);
        } else if (src[i] == i) {
            int fl = fcntl(i, F_GETFD, 0);
            if (fl >= 0 && (fl & FD_CLOEXEC)) (void)fcntl(i, F_SETFD, fl & ~FD_CLOEXEC);
        }
    }
}

static ssize_t write_full(int fd, const void *buf, size_t n) {
    const unsigned char *p = (const unsigned char *)buf;
    size_t done = 0u;
    while (done < n) {
        ssize_t w = write(fd, p + done, n - done);
        if (w < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        done += (size_t)w;
    }
    return (ssize_t)done;
}

static ssize_t read_full(int fd, void *buf, size_t n) {
    unsigned char *p = (unsigned char *)buf;
    size_t done = 0u;
    while (done < n) {
        ssize_t r = read(fd, p + done, n - done);
        if (r < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (r == 0) break;
        done += (size_t)r;
    }
    return (ssize_t)done;
}

static int status_to_code(int st) {
    if (WIFEXITED(st)) return WEXITSTATUS(st);
    if (WIFSIGNALED(st)) return 128 + WTERMSIG(st);
    return 1;
}

static char *resolve_program_path(const char *prog) {
    if (!prog || !prog[0]) return NULL;
    if (strchr(prog, '/') != NULL) {
        return strdup(prog);
    }
    const char *path = getenv("PATH");
    if (!path || !path[0]) path = "/usr/bin:/bin";
    size_t plen = strlen(prog);
    const char *p = path;
    for (;;) {
        const char *colon = strchr(p, ':');
        size_t dlen = colon ? (size_t)(colon - p) : strlen(p);
        const char *dir = dlen ? p : ".";
        size_t eff_dlen = dlen ? dlen : 1u;
        size_t total = eff_dlen + 1u + plen + 1u;
        char *cand = (char *)malloc(total);
        if (!cand) return NULL;
        memcpy(cand, dir, eff_dlen);
        cand[eff_dlen] = '/';
        memcpy(cand + eff_dlen + 1u, prog, plen);
        cand[eff_dlen + 1u + plen] = '\0';
        struct stat st;
        if (stat(cand, &st) == 0 && !S_ISDIR(st.st_mode) && access(cand, X_OK) == 0) {
            return cand;
        }
        free(cand);
        if (!colon) break;
        p = colon + 1;
    }
    return NULL;
}

typedef struct {
    int32_t err;
    int32_t child_pid;
} ready_msg_t;

/* Runs in the forked guardian process: strictly async-signal-safe syscalls only. */
static void guardian_main(
    int death_rd,
    int ready_wr,
    const char *prog_path,
    char *const argv[],
    char *const envp[],
    int in_fd,
    int out_fd,
    int err_fd) {
    /* Reset inherited signal dispositions so parent handlers never run here. */
    struct sigaction dfl;
    memset(&dfl, 0, sizeof(dfl));
    dfl.sa_handler = SIG_DFL;
    sigemptyset(&dfl.sa_mask);
    (void)sigaction(SIGINT, &dfl, NULL);
    (void)sigaction(SIGTERM, &dfl, NULL);
    (void)sigaction(SIGHUP, &dfl, NULL);
    (void)setpgid(0, 0);
    /* Close inherited parent fds (including other children's death_wr ends). */
    close_inherited_fds(death_rd, ready_wr, in_fd, out_fd, err_fd);

    int sig_pipe[2] = { -1, -1 };
    if (make_cloexec_pipe(sig_pipe, 1) != 0) {
        ready_msg_t msg = { errno ? errno : EIO, -1 };
        (void)write_full(ready_wr, &msg, sizeof(msg));
        close(ready_wr);
        close(death_rd);
        _exit(127);
    }
    g_sigchld_wr = (sig_atomic_t)sig_pipe[1];
    struct sigaction sa_chld;
    memset(&sa_chld, 0, sizeof(sa_chld));
    sa_chld.sa_handler = guardian_on_sigchld;
    sigemptyset(&sa_chld.sa_mask);
    sa_chld.sa_flags = SA_NOCLDSTOP;
    (void)sigaction(SIGCHLD, &sa_chld, NULL);

    int exec_pipe[2] = { -1, -1 };
    if (make_cloexec_pipe(exec_pipe, 0) != 0) {
        ready_msg_t msg = { errno ? errno : EIO, -1 };
        (void)write_full(ready_wr, &msg, sizeof(msg));
        close(ready_wr);
        close(death_rd);
        _exit(127);
    }

    pid_t guardian_pid = getpid();
    pid_t child = fork();
    if (child < 0) {
        ready_msg_t msg = { errno ? errno : EAGAIN, -1 };
        (void)write_full(ready_wr, &msg, sizeof(msg));
        close(exec_pipe[0]);
        close(exec_pipe[1]);
        close(ready_wr);
        close(death_rd);
        _exit(127);
    }
    if (child == 0) {
        /* Grandchild: own process group + kill-on-guardian-death (Linux). */
        (void)setpgid(0, 0);
        (void)sigaction(SIGCHLD, &dfl, NULL);
#if defined(__linux__)
        (void)prctl(PR_SET_PDEATHSIG, SIGKILL);
        if (getppid() != guardian_pid) _exit(137);
#else
        (void)guardian_pid;
#endif
        install_stdio_fds(in_fd, out_fd, err_fd);
        execve(prog_path, argv, envp ? envp : environ);
        int e = errno ? errno : ENOENT;
        (void)write_full(exec_pipe[1], &e, sizeof(e));
        _exit(127);
    }

    (void)setpgid(child, child);
    close(exec_pipe[1]);

    int exec_err = 0;
    ssize_t rn = read_full(exec_pipe[0], &exec_err, sizeof(exec_err));
    close(exec_pipe[0]);
    if (rn == (ssize_t)sizeof(exec_err)) {
        int st = 0;
        while (waitpid(child, &st, 0) < 0 && errno == EINTR) {}
        ready_msg_t msg = { exec_err, -1 };
        (void)write_full(ready_wr, &msg, sizeof(msg));
        close(ready_wr);
        close(death_rd);
        _exit(127);
    }

    ready_msg_t msg = { 0, (int32_t)child };
    (void)write_full(ready_wr, &msg, sizeof(msg));
    close(ready_wr);

    /* Wait until either grandchild exits OR parent closes/kills death pipe. */
    int child_status = 0;
    int child_reaped = 0;
    int killing = 0;
    uint64_t kill_dl_ns = 0u;
    for (;;) {
        int st = 0;
        pid_t wp = waitpid(child, &st, WNOHANG);
        if (wp == child) {
            child_status = st;
            child_reaped = 1;
            break;
        }
        if (wp < 0 && errno == ECHILD) {
            child_reaped = 1;
            break;
        }

        int wait_ms = -1;
        if (killing) {
            uint64_t now = posix_now_ns();
            if (now >= kill_dl_ns) {
                (void)kill(-child, SIGKILL);
                (void)kill(child, SIGKILL);
                break;
            }
            uint64_t rem = (kill_dl_ns - now + 999999ULL) / 1000000ULL;
            wait_ms = rem > 50u ? 50 : (int)rem;
        }

        struct pollfd pfds[2];
        nfds_t nf = 0u;
        pfds[nf].fd = sig_pipe[0];
        pfds[nf].events = POLLIN;
        pfds[nf].revents = 0;
        nf++;
        if (!killing) {
            pfds[nf].fd = death_rd;
            pfds[nf].events = POLLIN;
            pfds[nf].revents = 0;
            nf++;
        }
        int pr = poll(pfds, nf, wait_ms);
        if (pr < 0) {
            if (errno == EINTR) continue;
            (void)kill(-child, SIGKILL);
            break;
        }
        if (pfds[0].revents != 0) {
            unsigned char drain[32];
            while (read(sig_pipe[0], drain, sizeof(drain)) > 0) {}
        }
        if (!killing && nf > 1u && pfds[1].revents != 0) {
            unsigned char cmd[9];
            ssize_t n = read_full(death_rd, cmd, sizeof(cmd));
            if (n == (ssize_t)sizeof(cmd) && cmd[0] == 'G') {
                uint64_t grace_ms = 0u;
                memcpy(&grace_ms, cmd + 1, sizeof(grace_ms));
                (void)kill(-child, SIGTERM);
                (void)kill(child, SIGTERM);
                if (grace_ms == 0u) {
                    (void)kill(-child, SIGKILL);
                    (void)kill(child, SIGKILL);
                    break;
                }
                killing = 1;
                uint64_t now = posix_now_ns();
                uint64_t gns = grace_ms > UINT64_MAX / 1000000ULL ? UINT64_MAX : grace_ms * 1000000ULL;
                kill_dl_ns = (gns > UINT64_MAX - now) ? UINT64_MAX : (now + gns);
            } else {
                /* EOF (parent exited or SIGKILLed) or explicit immediate kill: nuke group! */
                (void)kill(-child, SIGKILL);
                (void)kill(child, SIGKILL);
                break;
            }
        }
    }

    /* Always kill the entire child process group on guardian exit so
     * grandchildren never outlive either the child or the scope. */
    (void)kill(-child, SIGKILL);
    if (!child_reaped) {
        while (waitpid(child, &child_status, 0) < 0 && errno == EINTR) {}
    }
    close(sig_pipe[0]);
    close(sig_pipe[1]);
    close(death_rd);
    _exit(status_to_code(child_status));
}

static child_entry_t *find_child(slime_child_scope_t *scope, uint64_t child_id) {
    if (!scope || child_id == 0u) return NULL;
    for (size_t i = 0; i < scope->len; i++) {
        if (scope->items[i].id == child_id) return &scope->items[i];
    }
    return NULL;
}

uint32_t slime_child_scope_create(slime_child_scope_t **out_scope) {
    if (!out_scope) return SLIME_CHILD_ERR_INVALID;
    *out_scope = NULL;
    slime_child_scope_t *sc = (slime_child_scope_t *)calloc(1u, sizeof(*sc));
    if (!sc) return SLIME_CHILD_ERR_IO;
    if (pthread_mutex_init(&sc->mu, NULL) != 0) {
        free(sc);
        return SLIME_CHILD_ERR_IO;
    }
    if (pthread_cond_init(&sc->cv, NULL) != 0) {
        pthread_mutex_destroy(&sc->mu);
        free(sc);
        return SLIME_CHILD_ERR_IO;
    }
    sc->next_id = 1u;
    *out_scope = sc;
    return SLIME_CHILD_OK;
}

uint32_t slime_child_scope_spawn(
    slime_child_scope_t *scope,
    char *const argv[],
    char *const envp[],
    int in_fd,
    int out_fd,
    int err_fd,
    uint64_t *out_child_id) {
    if (!scope || !argv || !argv[0] || !argv[0][0] || !out_child_id) {
        return SLIME_CHILD_ERR_INVALID;
    }
    *out_child_id = 0u;

    char *prog_path = resolve_program_path(argv[0]);
    if (!prog_path) return SLIME_CHILD_ERR_NOT_FOUND;

    int death_pipe[2] = { -1, -1 };
    int ready_pipe[2] = { -1, -1 };
    if (make_death_socketpair(death_pipe) != 0) {
        free(prog_path);
        return SLIME_CHILD_ERR_IO;
    }
    if (make_cloexec_pipe(ready_pipe, 0) != 0) {
        close(death_pipe[0]);
        close(death_pipe[1]);
        free(prog_path);
        return SLIME_CHILD_ERR_IO;
    }

    pid_t gpid = fork();
    if (gpid < 0) {
        close(death_pipe[0]);
        close(death_pipe[1]);
        close(ready_pipe[0]);
        close(ready_pipe[1]);
        free(prog_path);
        return SLIME_CHILD_ERR_IO;
    }
    if (gpid == 0) {
        close(death_pipe[1]);
        close(ready_pipe[0]);
        guardian_main(death_pipe[0], ready_pipe[1], prog_path, argv, envp, in_fd, out_fd, err_fd);
    }

    close(death_pipe[0]);
    close(ready_pipe[1]);
    free(prog_path);

    ready_msg_t msg = { EIO, -1 };
    ssize_t rn = read_full(ready_pipe[0], &msg, sizeof(msg));
    close(ready_pipe[0]);
    if (rn != (ssize_t)sizeof(msg) || msg.err != 0 || msg.child_pid <= 0) {
        close(death_pipe[1]);
        int st = 0;
        while (waitpid(gpid, &st, 0) < 0 && errno == EINTR) {}
        return (msg.err == ENOENT) ? SLIME_CHILD_ERR_NOT_FOUND : SLIME_CHILD_ERR_IO;
    }

    pthread_mutex_lock(&scope->mu);
    if (scope->len == scope->cap) {
        size_t ncap = scope->cap ? (scope->cap * 2u) : 8u;
        child_entry_t *ni = (child_entry_t *)realloc(scope->items, ncap * sizeof(*ni));
        if (!ni) {
            pthread_mutex_unlock(&scope->mu);
            send_death_cmd(death_pipe[1], 'K', 0u);
            close(death_pipe[1]);
            int st = 0;
            while (waitpid(gpid, &st, 0) < 0 && errno == EINTR) {}
            return SLIME_CHILD_ERR_IO;
        }
        scope->items = ni;
        scope->cap = ncap;
    }
    uint64_t id = scope->next_id++;
    if (id == 0u) id = scope->next_id++;
    child_entry_t *e = &scope->items[scope->len++];
    e->id = id;
    e->guardian_pid = gpid;
    e->child_pid = (pid_t)msg.child_pid;
    e->death_wr = death_pipe[1];
    e->alive = 1;
    e->reaping = 0;
    e->exit_code = 0;
    *out_child_id = id;
    pthread_mutex_unlock(&scope->mu);
    return SLIME_CHILD_OK;
}

static uint32_t wait_child_locked(
    slime_child_scope_t *scope,
    uint64_t child_id,
    uint64_t timeout_ms,
    int32_t *out_exit_code) {
    uint64_t start = posix_now_ns();
    uint64_t limit_ns = (timeout_ms == UINT64_MAX || timeout_ms > UINT64_MAX / 1000000ULL)
        ? UINT64_MAX
        : timeout_ms * 1000000ULL;
    uint64_t dl = (limit_ns > UINT64_MAX - start) ? UINT64_MAX : (start + limit_ns);
    for (;;) {
        child_entry_t *e = find_child(scope, child_id);
        if (!e) return SLIME_CHILD_ERR_NOT_FOUND;
        if (!e->alive) {
            if (out_exit_code) *out_exit_code = e->exit_code;
            return SLIME_CHILD_OK;
        }
        if (e->reaping) {
            struct timespec ts = { 0, 1000000L };
            pthread_mutex_unlock(&scope->mu);
            (void)nanosleep(&ts, NULL);
            pthread_mutex_lock(&scope->mu);
            continue;
        }
        pid_t gpid = e->guardian_pid;
        e->reaping = 1;
        pthread_mutex_unlock(&scope->mu);
        int st = 0;
        pid_t wp = waitpid(gpid, &st, (timeout_ms == UINT64_MAX) ? 0 : WNOHANG);
        int saved_err = errno;
        pthread_mutex_lock(&scope->mu);
        e = find_child(scope, child_id);
        if (!e) return SLIME_CHILD_ERR_NOT_FOUND;
        e->reaping = 0;
        if (wp == gpid) {
            int wfd = e->death_wr;
            e->death_wr = -1;
            e->exit_code = status_to_code(st);
            e->alive = 0;
            int32_t code = e->exit_code;
            pthread_cond_broadcast(&scope->cv);
            pthread_mutex_unlock(&scope->mu);
            if (wfd >= 0) close(wfd);
            pthread_mutex_lock(&scope->mu);
            if (out_exit_code) *out_exit_code = code;
            return SLIME_CHILD_OK;
        }
        if (wp < 0) {
            if (saved_err == EINTR) continue;
            int wfd = e->death_wr;
            e->death_wr = -1;
            e->alive = 0;
            pthread_cond_broadcast(&scope->cv);
            pthread_mutex_unlock(&scope->mu);
            if (wfd >= 0) close(wfd);
            pthread_mutex_lock(&scope->mu);
            return SLIME_CHILD_ERR_IO;
        }
        pthread_cond_broadcast(&scope->cv);
        uint64_t now = posix_now_ns();
        if (now >= dl) return SLIME_CHILD_ERR_TIMED_OUT;
        struct timespec ts = { 0, 2000000L };
        pthread_mutex_unlock(&scope->mu);
        (void)nanosleep(&ts, NULL);
        pthread_mutex_lock(&scope->mu);
    }
}

uint32_t slime_child_scope_wait(
    slime_child_scope_t *scope,
    uint64_t child_id,
    uint64_t timeout_ms,
    int32_t *out_exit_code) {
    if (!scope) return SLIME_CHILD_ERR_NOT_FOUND;
    pthread_mutex_lock(&scope->mu);
    uint32_t rc = wait_child_locked(scope, child_id, timeout_ms, out_exit_code);
    pthread_mutex_unlock(&scope->mu);
    return rc;
}

uint32_t slime_child_scope_kill(
    slime_child_scope_t *scope,
    uint64_t child_id,
    uint64_t grace_ms) {
    if (!scope) return SLIME_CHILD_ERR_NOT_FOUND;
    pthread_mutex_lock(&scope->mu);
    child_entry_t *e = find_child(scope, child_id);
    if (!e) {
        pthread_mutex_unlock(&scope->mu);
        return SLIME_CHILD_ERR_NOT_FOUND;
    }
    if (!e->alive) {
        pthread_mutex_unlock(&scope->mu);
        return SLIME_CHILD_OK;
    }
    int wfd = e->death_wr;
    e->death_wr = -1;
    pid_t cpid = e->child_pid;
    pthread_mutex_unlock(&scope->mu);

    if (wfd >= 0) {
        send_death_cmd(wfd, grace_ms > 0u ? (unsigned char)'G' : (unsigned char)'K', grace_ms);
        close(wfd);
    } else if (grace_ms == 0u) {
        (void)kill(-cpid, SIGKILL);
    }

    pthread_mutex_lock(&scope->mu);
    uint32_t rc = wait_child_locked(scope, child_id, UINT64_MAX, NULL);
    pthread_mutex_unlock(&scope->mu);
    return rc == SLIME_CHILD_ERR_NOT_FOUND ? SLIME_CHILD_OK : rc;
}

void slime_child_scope_cancel_all(slime_child_scope_t *scope, uint64_t grace_ms) {
    if (!scope) return;
    for (;;) {
        int fds[32];
        size_t nf = 0u;
        pthread_mutex_lock(&scope->mu);
        for (size_t i = 0; i < scope->len && nf < 32u; i++) {
            if (scope->items[i].alive && scope->items[i].death_wr >= 0) {
                fds[nf++] = scope->items[i].death_wr;
                scope->items[i].death_wr = -1;
            }
        }
        pthread_mutex_unlock(&scope->mu);
        if (nf == 0u) break;
        for (size_t i = 0; i < nf; i++) {
            send_death_cmd(fds[i], grace_ms > 0u ? (unsigned char)'G' : (unsigned char)'K', grace_ms);
            close(fds[i]);
        }
    }
}

void slime_child_scope_destroy(slime_child_scope_t *scope, uint64_t grace_ms) {
    if (!scope) return;
    /* Signal all live children simultaneously so they share one grace_ms deadline. */
    slime_child_scope_cancel_all(scope, grace_ms);
    pthread_mutex_lock(&scope->mu);
    for (size_t i = 0; i < scope->len; i++) {
        uint64_t id = scope->items[i].id;
        if (scope->items[i].alive) {
            (void)wait_child_locked(scope, id, UINT64_MAX, NULL);
        } else if (scope->items[i].death_wr >= 0) {
            int wfd = scope->items[i].death_wr;
            scope->items[i].death_wr = -1;
            pthread_mutex_unlock(&scope->mu);
            close(wfd);
            pthread_mutex_lock(&scope->mu);
        }
    }
    pthread_mutex_unlock(&scope->mu);
    pthread_cond_destroy(&scope->cv);
    pthread_mutex_destroy(&scope->mu);
    free(scope->items);
    free(scope);
}

uint64_t slime_child_scope_pid(slime_child_scope_t *scope, uint64_t child_id) {
    if (!scope) return 0u;
    pthread_mutex_lock(&scope->mu);
    child_entry_t *e = find_child(scope, child_id);
    uint64_t pid = (!e || !e->alive) ? 0u : (uint64_t)e->child_pid;
    pthread_mutex_unlock(&scope->mu);
    return pid;
}

#endif
