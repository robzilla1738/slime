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
    sc->job = job;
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

    if (scope->len == scope->cap) {
        size_t ncap = scope->cap ? (scope->cap * 2u) : 8u;
        child_entry_t *ni = (child_entry_t *)realloc(scope->items, ncap * sizeof(*ni));
        if (!ni) {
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
    return SLIME_CHILD_OK;
}

uint32_t slime_child_scope_wait(
    slime_child_scope_t *scope,
    uint64_t child_id,
    uint64_t timeout_ms,
    int32_t *out_exit_code) {
    child_entry_t *e = find_child(scope, child_id);
    if (!e) return SLIME_CHILD_ERR_NOT_FOUND;
    if (!e->alive) {
        if (out_exit_code) *out_exit_code = e->exit_code;
        return SLIME_CHILD_OK;
    }
    DWORD wms = (timeout_ms == UINT64_MAX) ? INFINITE : (timeout_ms > 0xfffffffeULL ? 0xfffffffeU : (DWORD)timeout_ms);
    DWORD wr = WaitForSingleObject(e->proc, wms);
    if (wr == WAIT_TIMEOUT) return SLIME_CHILD_ERR_TIMED_OUT;
    if (wr != WAIT_OBJECT_0) return SLIME_CHILD_ERR_IO;
    DWORD code = 0u;
    (void)GetExitCodeProcess(e->proc, &code);
    e->exit_code = (int32_t)code;
    e->alive = 0;
    CloseHandle(e->proc);
    e->proc = NULL;
    if (out_exit_code) *out_exit_code = e->exit_code;
    return SLIME_CHILD_OK;
}

uint32_t slime_child_scope_kill(
    slime_child_scope_t *scope,
    uint64_t child_id,
    uint64_t grace_ms) {
    child_entry_t *e = find_child(scope, child_id);
    if (!e) return SLIME_CHILD_ERR_NOT_FOUND;
    if (!e->alive) return SLIME_CHILD_OK;
    if (grace_ms > 0u) {
        (void)GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, e->pid);
        DWORD wr = WaitForSingleObject(e->proc, grace_ms > 0xfffffffeULL ? 0xfffffffeU : (DWORD)grace_ms);
        if (wr == WAIT_OBJECT_0) {
            DWORD code = 0u;
            (void)GetExitCodeProcess(e->proc, &code);
            e->exit_code = (int32_t)code;
            e->alive = 0;
            CloseHandle(e->proc);
            e->proc = NULL;
            return SLIME_CHILD_OK;
        }
    }
    (void)TerminateProcess(e->proc, 137u);
    (void)WaitForSingleObject(e->proc, 5000u);
    e->exit_code = 137;
    e->alive = 0;
    CloseHandle(e->proc);
    e->proc = NULL;
    return SLIME_CHILD_OK;
}

void slime_child_scope_destroy(slime_child_scope_t *scope, uint64_t grace_ms) {
    if (!scope) return;
    if (grace_ms > 0u) {
        for (size_t i = 0; i < scope->len; i++) {
            if (scope->items[i].alive) {
                (void)slime_child_scope_kill(scope, scope->items[i].id, grace_ms);
            }
        }
    }
    if (scope->job) {
        (void)TerminateJobObject(scope->job, 137u);
        CloseHandle(scope->job);
        scope->job = NULL;
    }
    for (size_t i = 0; i < scope->len; i++) {
        if (scope->items[i].proc) {
            (void)WaitForSingleObject(scope->items[i].proc, 5000u);
            CloseHandle(scope->items[i].proc);
        }
    }
    free(scope->items);
    free(scope);
}

uint64_t slime_child_scope_pid(slime_child_scope_t *scope, uint64_t child_id) {
    child_entry_t *e = find_child(scope, child_id);
    if (!e || !e->alive) return 0u;
    return (uint64_t)e->pid;
}

#else /* POSIX (Linux & macOS) */

#include <fcntl.h>
#include <poll.h>
#include <signal.h>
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
    int32_t exit_code;
} child_entry_t;

struct slime_child_scope {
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
        if (in_fd >= 0 && in_fd != STDIN_FILENO) (void)dup2(in_fd, STDIN_FILENO);
        if (out_fd >= 0 && out_fd != STDOUT_FILENO) (void)dup2(out_fd, STDOUT_FILENO);
        if (err_fd >= 0 && err_fd != STDERR_FILENO) (void)dup2(err_fd, STDERR_FILENO);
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
    if (make_cloexec_pipe(death_pipe, 0) != 0) {
        free(prog_path);
        return SLIME_CHILD_ERR_IO;
    }
    if (make_cloexec_pipe(ready_pipe, 0) != 0) {
        close(death_pipe[0]);
        close(death_pipe[1]);
        free(prog_path);
        return SLIME_CHILD_ERR_IO;
    }

    if (scope->len == scope->cap) {
        size_t ncap = scope->cap ? (scope->cap * 2u) : 8u;
        child_entry_t *ni = (child_entry_t *)realloc(scope->items, ncap * sizeof(*ni));
        if (!ni) {
            close(death_pipe[0]);
            close(death_pipe[1]);
            close(ready_pipe[0]);
            close(ready_pipe[1]);
            free(prog_path);
            return SLIME_CHILD_ERR_IO;
        }
        scope->items = ni;
        scope->cap = ncap;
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

    uint64_t id = scope->next_id++;
    if (id == 0u) id = scope->next_id++;
    child_entry_t *e = &scope->items[scope->len++];
    e->id = id;
    e->guardian_pid = gpid;
    e->child_pid = (pid_t)msg.child_pid;
    e->death_wr = death_pipe[1];
    e->alive = 1;
    e->exit_code = 0;
    *out_child_id = id;
    return SLIME_CHILD_OK;
}

uint32_t slime_child_scope_wait(
    slime_child_scope_t *scope,
    uint64_t child_id,
    uint64_t timeout_ms,
    int32_t *out_exit_code) {
    child_entry_t *e = find_child(scope, child_id);
    if (!e) return SLIME_CHILD_ERR_NOT_FOUND;
    if (!e->alive) {
        if (out_exit_code) *out_exit_code = e->exit_code;
        return SLIME_CHILD_OK;
    }
    uint64_t start = posix_now_ns();
    uint64_t limit_ns = (timeout_ms == UINT64_MAX || timeout_ms > UINT64_MAX / 1000000ULL)
        ? UINT64_MAX
        : timeout_ms * 1000000ULL;
    uint64_t dl = (limit_ns > UINT64_MAX - start) ? UINT64_MAX : (start + limit_ns);
    for (;;) {
        int st = 0;
        pid_t wp = waitpid(e->guardian_pid, &st, (timeout_ms == UINT64_MAX) ? 0 : WNOHANG);
        if (wp == e->guardian_pid) {
            e->exit_code = status_to_code(st);
            e->alive = 0;
            if (e->death_wr >= 0) { close(e->death_wr); e->death_wr = -1; }
            if (out_exit_code) *out_exit_code = e->exit_code;
            return SLIME_CHILD_OK;
        }
        if (wp < 0) {
            if (errno == EINTR) continue;
            e->alive = 0;
            if (e->death_wr >= 0) { close(e->death_wr); e->death_wr = -1; }
            return SLIME_CHILD_ERR_IO;
        }
        uint64_t now = posix_now_ns();
        if (now >= dl) return SLIME_CHILD_ERR_TIMED_OUT;
        struct timespec ts = { 0, 2000000L };
        (void)nanosleep(&ts, NULL);
    }
}

uint32_t slime_child_scope_kill(
    slime_child_scope_t *scope,
    uint64_t child_id,
    uint64_t grace_ms) {
    child_entry_t *e = find_child(scope, child_id);
    if (!e) return SLIME_CHILD_ERR_NOT_FOUND;
    if (!e->alive) return SLIME_CHILD_OK;
    if (e->death_wr >= 0) {
        if (grace_ms > 0u) {
            unsigned char cmd[9];
            cmd[0] = 'G';
            memcpy(cmd + 1, &grace_ms, sizeof(grace_ms));
            (void)write_full(e->death_wr, cmd, sizeof(cmd));
        }
        close(e->death_wr);
        e->death_wr = -1;
    } else {
        (void)kill(-e->child_pid, SIGKILL);
    }
    int st = 0;
    while (waitpid(e->guardian_pid, &st, 0) < 0 && errno == EINTR) {}
    e->exit_code = status_to_code(st);
    e->alive = 0;
    return SLIME_CHILD_OK;
}

void slime_child_scope_destroy(slime_child_scope_t *scope, uint64_t grace_ms) {
    if (!scope) return;
    for (size_t i = 0; i < scope->len; i++) {
        if (scope->items[i].alive) {
            (void)slime_child_scope_kill(scope, scope->items[i].id, grace_ms);
        } else if (scope->items[i].death_wr >= 0) {
            close(scope->items[i].death_wr);
            scope->items[i].death_wr = -1;
        }
    }
    free(scope->items);
    free(scope);
}

uint64_t slime_child_scope_pid(slime_child_scope_t *scope, uint64_t child_id) {
    child_entry_t *e = find_child(scope, child_id);
    if (!e || !e->alive) return 0u;
    return (uint64_t)e->child_pid;
}

#endif
