/*
 * Slime out-of-process C library sandbox implementation (POSIX).
 * Non-POSIX and freestanding builds return SLIME_ABI_ERR_INVALID_ARG cleanly.
 */

#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_sandbox.h"

#if !defined(_WIN32) && !defined(SLIME_FREESTANDING)

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

typedef struct SandboxFrameHdr {
    uint32_t op;
    uint32_t seq;
    int32_t  status;
    uint32_t len;
} SandboxFrameHdr;

static void set_sb_err(SlimeAbiError *out_err, int32_t code, uint64_t req_len, const char *msg) {
    if (out_err) {
        *out_err = slime_abi_error_make(code, 0, 2u, req_len, msg, strlen(msg));
    }
}

static uint64_t now_ms(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0u;
    }
    return (uint64_t)ts.tv_sec * 1000u + (uint64_t)(ts.tv_nsec / 1000000L);
}

static int write_all(int fd, const void *buf, size_t n) {
    const uint8_t *p = (const uint8_t *)buf;
    size_t sent = 0u;
    while (sent < n) {
        ssize_t w = send(fd, p + sent, n - sent,
#ifdef MSG_NOSIGNAL
                         MSG_NOSIGNAL
#else
                         0
#endif
        );
        if (w < 0) {
            if (errno == EINTR) {
                continue;
            }
            return -1;
        }
        if (w == 0) {
            return -1;
        }
        sent += (size_t)w;
    }
    return 0;
}

/* Reads exact `n` bytes; returns 0 on success, -1 on EOF/error, -2 timeout, -3 cancel. */
static int read_all_deadline(
    int fd,
    void *buf,
    size_t n,
    uint64_t deadline_ms,
    int has_deadline,
    const SlimeCancelToken *cancel) {
    uint8_t *p = (uint8_t *)buf;
    size_t got = 0u;
    while (got < n) {
        if (cancel && slime_cancel_token_is_cancelled(cancel)) {
            return -3;
        }
        if (has_deadline || cancel) {
            int wait_ms = 50;
            if (has_deadline) {
                uint64_t cur = now_ms();
                if (cur >= deadline_ms) {
                    return -2;
                }
                uint64_t rem = deadline_ms - cur;
                if (!cancel) {
                    wait_ms = rem > 60000u ? 60000 : (int)rem;
                } else if (rem < (uint64_t)wait_ms) {
                    wait_ms = (int)rem;
                }
            }
            struct pollfd pfd;
            pfd.fd = fd;
            pfd.events = POLLIN;
            pfd.revents = 0;
            int pr = poll(&pfd, 1, wait_ms);
            if (pr < 0) {
                if (errno == EINTR) {
                    continue;
                }
                return -1;
            }
            if (pr == 0) {
                continue;
            }
        }
        ssize_t r = recv(fd, p + got, n - got, 0);
        if (r < 0) {
            if (errno == EINTR) {
                continue;
            }
            return -1;
        }
        if (r == 0) {
            return -1;
        }
        got += (size_t)r;
    }
    return 0;
}

static void apply_limits(const SlimeSandboxLimits *lim) {
    struct rlimit rl;
    rl.rlim_cur = 0;
    rl.rlim_max = 0;
    (void)setrlimit(RLIMIT_CORE, &rl);
    if (!lim) {
        return;
    }
    if (lim->max_memory_bytes > 0u) {
        rl.rlim_cur = (rlim_t)lim->max_memory_bytes;
        rl.rlim_max = (rlim_t)lim->max_memory_bytes;
        /* Best-effort: macOS ignores/rejects RLIMIT_AS on some kernels. */
        (void)setrlimit(RLIMIT_AS, &rl);
    }
    if (lim->max_cpu_secs > 0u) {
        rl.rlim_cur = (rlim_t)lim->max_cpu_secs;
        rl.rlim_max = (rlim_t)lim->max_cpu_secs;
        (void)setrlimit(RLIMIT_CPU, &rl);
    }
    if (lim->max_open_files > 0u) {
        rl.rlim_cur = (rlim_t)lim->max_open_files;
        rl.rlim_max = (rlim_t)lim->max_open_files;
        (void)setrlimit(RLIMIT_NOFILE, &rl);
    }
}

static void close_inherited_fds(int keep_fd) {
    struct rlimit rl;
    long max_fd = 1024;
    if (getrlimit(RLIMIT_NOFILE, &rl) == 0 && rl.rlim_cur != RLIM_INFINITY) {
        if (rl.rlim_cur > 0 && rl.rlim_cur < 65536) {
            max_fd = (long)rl.rlim_cur;
        } else if (rl.rlim_cur >= 65536) {
            max_fd = 65536;
        }
    }
    for (int fd = 3; fd < (int)max_fd; fd++) {
        if (fd != keep_fd) {
            close(fd);
        }
    }
}

static void child_loop(
    int fd,
    uint32_t max_frame,
    const SlimeSandboxLimits *limits,
    SlimeSandboxHandlerFn handler,
    void *ctx) {
    (void)setpgid(0, 0);
    close_inherited_fds(fd);
    apply_limits(limits);
    uint8_t *req_buf = (uint8_t *)malloc(max_frame);
    uint8_t *resp_buf = (uint8_t *)malloc(max_frame);
    if (!req_buf || !resp_buf) {
        free(req_buf);
        free(resp_buf);
        close(fd);
        _exit(125);
    }
    for (;;) {
        SandboxFrameHdr hdr;
        int rc = read_all_deadline(fd, &hdr, sizeof(hdr), 0u, 0, NULL);
        if (rc != 0 || hdr.op == SLIME_SANDBOX_OP_SHUTDOWN) {
            break;
        }
        if (hdr.len > max_frame) {
            SandboxFrameHdr out_hdr;
            out_hdr.op = hdr.op;
            out_hdr.seq = hdr.seq;
            out_hdr.status = SLIME_ABI_ERR_BUFFER_TOO_SMALL;
            out_hdr.len = 0u;
            (void)write_all(fd, &out_hdr, sizeof(out_hdr));
            break;
        }
        if (hdr.len > 0u) {
            rc = read_all_deadline(fd, req_buf, hdr.len, 0u, 0, NULL);
            if (rc != 0) {
                break;
            }
        }
        size_t resp_len = 0u;
        int32_t status = handler(ctx, hdr.op, req_buf, hdr.len, resp_buf, max_frame, &resp_len);
        if (resp_len > max_frame) {
            status = SLIME_ABI_ERR_BUFFER_TOO_SMALL;
            resp_len = 0u;
        }
        SandboxFrameHdr out_hdr;
        out_hdr.op = hdr.op;
        out_hdr.seq = hdr.seq;
        out_hdr.status = status;
        out_hdr.len = (uint32_t)resp_len;
        if (write_all(fd, &out_hdr, sizeof(out_hdr)) != 0) {
            break;
        }
        if (resp_len > 0u && write_all(fd, resp_buf, resp_len) != 0) {
            break;
        }
    }
    free(req_buf);
    free(resp_buf);
    close(fd);
    _exit(0);
}

static void kill_and_reap(SlimeSandbox *sb) {
    if (sb->child_pid > 0) {
        if (kill(-sb->child_pid, SIGKILL) != 0 && errno == ESRCH) {
            (void)kill(sb->child_pid, SIGKILL);
        }
        int wstatus = 0;
        while (waitpid(sb->child_pid, &wstatus, 0) < 0 && errno == EINTR) {
        }
        sb->child_pid = -1;
    }
    if (sb->fd >= 0) {
        close(sb->fd);
        sb->fd = -1;
    }
}

int32_t slime_sandbox_spawn(
    SlimeSandbox *sb,
    const SlimeSandboxLimits *limits,
    SlimeSandboxHandlerFn handler,
    void *handler_ctx,
    SlimeAbiError *out_err) {
    if (!sb || !handler) {
        set_sb_err(out_err, SLIME_ABI_ERR_NULL_PTR, 0u, "null sandbox or handler");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    memset(sb, 0, sizeof(*sb));
    sb->fd = -1;
    sb->child_pid = -1;
    uint32_t max_frame = (limits && limits->max_frame_bytes > 0u)
        ? limits->max_frame_bytes
        : SLIME_SANDBOX_MAX_FRAME_BYTES;
    if (max_frame > SLIME_SANDBOX_MAX_FRAME_BYTES) {
        set_sb_err(out_err, SLIME_ABI_ERR_INVALID_ARG, max_frame, "max_frame_bytes exceeds cap");
        return SLIME_ABI_ERR_INVALID_ARG;
    }
    uint32_t timeout_ms = (limits && limits->call_timeout_ms > 0u)
        ? limits->call_timeout_ms
        : 5000u;

    int fds[2] = { -1, -1 };
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, fds) != 0) {
        set_sb_err(out_err, SLIME_ABI_ERR_OOM, 0u, "socketpair failed");
        return SLIME_ABI_ERR_OOM;
    }
    pid_t pid = fork();
    if (pid < 0) {
        close(fds[0]);
        close(fds[1]);
        set_sb_err(out_err, SLIME_ABI_ERR_OOM, 0u, "fork failed");
        return SLIME_ABI_ERR_OOM;
    }
    if (pid == 0) {
        close(fds[0]);
        child_loop(fds[1], max_frame, limits, handler, handler_ctx);
    }
    close(fds[1]);
    (void)setpgid(pid, pid);
    (void)fcntl(fds[0], F_SETFD, FD_CLOEXEC);
#ifdef SO_NOSIGPIPE
    int one = 1;
    (void)setsockopt(fds[0], SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one));
#endif
    sb->fd = fds[0];
    sb->child_pid = (int)pid;
    sb->next_seq = 1u;
    sb->call_timeout_ms = timeout_ms;
    sb->max_frame_bytes = max_frame;
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}

int32_t slime_sandbox_call(
    SlimeSandbox *sb,
    uint32_t op,
    const uint8_t *req_ptr,
    size_t req_len,
    uint8_t *resp_buf,
    size_t resp_cap,
    size_t *out_resp_len,
    const SlimeCancelToken *cancel,
    SlimeAbiError *out_err) {
    if (out_resp_len) {
        *out_resp_len = 0u;
    }
    if (!sb || sb->closed || sb->child_crashed || sb->fd < 0) {
        set_sb_err(out_err, SLIME_ABI_ERR_STALE_HANDLE, 0u, "sandbox not running");
        return SLIME_ABI_ERR_STALE_HANDLE;
    }
    if (op == SLIME_SANDBOX_OP_SHUTDOWN) {
        set_sb_err(out_err, SLIME_ABI_ERR_INVALID_ARG, 0u, "reserved shutdown opcode");
        return SLIME_ABI_ERR_INVALID_ARG;
    }
    if (cancel && slime_cancel_token_is_cancelled(cancel)) {
        set_sb_err(out_err, SLIME_ABI_ERR_CANCELLED, 0u, "sandbox call cancelled");
        return SLIME_ABI_ERR_CANCELLED;
    }
    if (req_len > 0u && !req_ptr) {
        set_sb_err(out_err, SLIME_ABI_ERR_NULL_PTR, 0u, "null request buffer");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    if (resp_cap > 0u && !resp_buf) {
        set_sb_err(out_err, SLIME_ABI_ERR_NULL_PTR, 0u, "null response buffer");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    if (req_len > sb->max_frame_bytes) {
        set_sb_err(out_err, SLIME_ABI_ERR_BUFFER_TOO_SMALL, req_len, "request exceeds max frame");
        return SLIME_ABI_ERR_BUFFER_TOO_SMALL;
    }
    SandboxFrameHdr hdr;
    hdr.op = op;
    hdr.seq = sb->next_seq++;
    hdr.status = 0;
    hdr.len = (uint32_t)req_len;
    if (write_all(sb->fd, &hdr, sizeof(hdr)) != 0 ||
        (req_len > 0u && write_all(sb->fd, req_ptr, req_len) != 0)) {
        sb->child_crashed = 1u;
        kill_and_reap(sb);
        set_sb_err(out_err, SLIME_ABI_ERR_PANIC, 0u, "sandbox worker crashed on send");
        return SLIME_ABI_ERR_PANIC;
    }
    uint64_t deadline = now_ms() + (uint64_t)sb->call_timeout_ms;
    SandboxFrameHdr resp_hdr;
    int rc = read_all_deadline(sb->fd, &resp_hdr, sizeof(resp_hdr), deadline, 1, cancel);
    if (rc == -2) {
        sb->child_crashed = 1u;
        kill_and_reap(sb);
        set_sb_err(out_err, SLIME_ABI_ERR_CANCELLED, 0u, "sandbox call timed out");
        return SLIME_ABI_ERR_CANCELLED;
    }
    if (rc == -3) {
        sb->child_crashed = 1u;
        kill_and_reap(sb);
        set_sb_err(out_err, SLIME_ABI_ERR_CANCELLED, 0u, "sandbox call cancelled");
        return SLIME_ABI_ERR_CANCELLED;
    }
    if (rc != 0 || resp_hdr.seq != hdr.seq) {
        sb->child_crashed = 1u;
        kill_and_reap(sb);
        set_sb_err(out_err, SLIME_ABI_ERR_PANIC, 0u, "sandbox worker crashed or desynced");
        return SLIME_ABI_ERR_PANIC;
    }
    if (resp_hdr.len > sb->max_frame_bytes) {
        sb->child_crashed = 1u;
        kill_and_reap(sb);
        set_sb_err(out_err, SLIME_ABI_ERR_OVERFLOW, resp_hdr.len, "sandbox response exceeded max frame");
        return SLIME_ABI_ERR_OVERFLOW;
    }
    if (resp_hdr.len > resp_cap) {
        /* Drain oversized payload safely so caller can keep or destroy cleanly. */
        uint8_t sink[256];
        size_t rem = resp_hdr.len;
        while (rem > 0u) {
            size_t chunk = rem > sizeof(sink) ? sizeof(sink) : rem;
            if (read_all_deadline(sb->fd, sink, chunk, deadline, 1, NULL) != 0) {
                sb->child_crashed = 1u;
                kill_and_reap(sb);
                break;
            }
            rem -= chunk;
        }
        set_sb_err(out_err, SLIME_ABI_ERR_BUFFER_TOO_SMALL, resp_hdr.len, "response buffer too small");
        return SLIME_ABI_ERR_BUFFER_TOO_SMALL;
    }
    if (resp_hdr.len > 0u) {
        rc = read_all_deadline(sb->fd, resp_buf, resp_hdr.len, deadline, 1, cancel);
        if (rc != 0) {
            sb->child_crashed = 1u;
            kill_and_reap(sb);
            set_sb_err(
                out_err,
                rc == -1 ? SLIME_ABI_ERR_PANIC : SLIME_ABI_ERR_CANCELLED,
                0u,
                rc == -1 ? "sandbox crashed mid-response" : "sandbox response timed out or cancelled");
            return rc == -1 ? SLIME_ABI_ERR_PANIC : SLIME_ABI_ERR_CANCELLED;
        }
    }
    if (out_resp_len) {
        *out_resp_len = resp_hdr.len;
    }
    if (resp_hdr.status != SLIME_ABI_OK) {
        set_sb_err(out_err, resp_hdr.status, 0u, slime_abi_status_name(resp_hdr.status));
        return resp_hdr.status;
    }
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}

int32_t slime_sandbox_destroy(SlimeSandbox *sb, SlimeAbiError *out_err) {
    if (!sb) {
        set_sb_err(out_err, SLIME_ABI_ERR_NULL_PTR, 0u, "null sandbox");
        return SLIME_ABI_ERR_NULL_PTR;
    }
    if (sb->closed) {
        if (out_err) {
            *out_err = slime_abi_error_ok();
        }
        return SLIME_ABI_OK;
    }
    sb->closed = 1u;
    if (!sb->child_crashed && sb->fd >= 0) {
        SandboxFrameHdr shut;
        shut.op = SLIME_SANDBOX_OP_SHUTDOWN;
        shut.seq = sb->next_seq++;
        shut.status = 0;
        shut.len = 0u;
        (void)write_all(sb->fd, &shut, sizeof(shut));
        close(sb->fd);
        sb->fd = -1;
        if (sb->child_pid > 0) {
            int wstatus = 0;
            int waited = 0;
            for (int i = 0; i < 40; i++) {
                pid_t r = waitpid(sb->child_pid, &wstatus, WNOHANG);
                if (r == sb->child_pid || r < 0) {
                    waited = 1;
                    break;
                }
                struct timespec ts = { 0, 5000000L };
                nanosleep(&ts, NULL);
            }
            if (!waited) {
                if (kill(-sb->child_pid, SIGKILL) != 0 && errno == ESRCH) {
                    (void)kill(sb->child_pid, SIGKILL);
                }
                while (waitpid(sb->child_pid, &wstatus, 0) < 0 && errno == EINTR) {
                }
            }
            sb->child_pid = -1;
        }
    } else {
        kill_and_reap(sb);
    }
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}

#else

int32_t slime_sandbox_spawn(
    SlimeSandbox *sb,
    const SlimeSandboxLimits *limits,
    SlimeSandboxHandlerFn handler,
    void *handler_ctx,
    SlimeAbiError *out_err) {
    (void)sb; (void)limits; (void)handler; (void)handler_ctx;
    if (out_err) {
        *out_err = slime_abi_error_make(
            SLIME_ABI_ERR_INVALID_ARG, 0, 2u, 0u, "sandbox unsupported on this platform", 34);
    }
    return SLIME_ABI_ERR_INVALID_ARG;
}

int32_t slime_sandbox_call(
    SlimeSandbox *sb,
    uint32_t op,
    const uint8_t *req_ptr,
    size_t req_len,
    uint8_t *resp_buf,
    size_t resp_cap,
    size_t *out_resp_len,
    const SlimeCancelToken *cancel,
    SlimeAbiError *out_err) {
    (void)sb; (void)op; (void)req_ptr; (void)req_len; (void)resp_buf;
    (void)resp_cap; (void)out_resp_len; (void)cancel;
    if (out_err) {
        *out_err = slime_abi_error_make(
            SLIME_ABI_ERR_INVALID_ARG, 0, 2u, 0u, "sandbox unsupported on this platform", 34);
    }
    return SLIME_ABI_ERR_INVALID_ARG;
}

int32_t slime_sandbox_destroy(SlimeSandbox *sb, SlimeAbiError *out_err) {
    (void)sb;
    if (out_err) {
        *out_err = slime_abi_error_ok();
    }
    return SLIME_ABI_OK;
}

#endif
