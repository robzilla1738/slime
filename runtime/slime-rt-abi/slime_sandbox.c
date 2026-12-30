/*
 * Slime out-of-process C library sandbox implementation (POSIX).
 * Non-POSIX and freestanding builds return SLIME_ABI_ERR_INVALID_ARG cleanly.
 */

#if defined(__linux__)
#define _GNU_SOURCE
#elif !defined(_WIN32)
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
#ifdef __linux__
#include <linux/audit.h>
#include <linux/filter.h>
#include <linux/landlock.h>
#include <linux/seccomp.h>
#include <stddef.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#elif defined(__APPLE__)
#include <sandbox.h>
#endif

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

static int write_all(int fd, const void *buf, size_t n, int use_rw) {
    const uint8_t *p = (const uint8_t *)buf;
    size_t sent = 0u;
    while (sent < n) {
#ifdef MSG_NOSIGNAL
        ssize_t w = use_rw ? write(fd, p + sent, n - sent) : send(fd, p + sent, n - sent, MSG_NOSIGNAL);
#else
        ssize_t w = use_rw ? write(fd, p + sent, n - sent) : send(fd, p + sent, n - sent, 0);
#endif
        if (w < 0) { if (errno == EINTR) continue; return -1; }
        if (w == 0) return -1;
        sent += (size_t)w;
    }
    return 0;
}

/* Reads exact `n` bytes; returns 0 on success, -1 on EOF/error, -2 timeout, -3 cancel. */
static int read_all_deadline(int fd, void *buf, size_t n, uint64_t deadline_ms, int has_deadline, const SlimeCancelToken *cancel, int use_rw) {
    uint8_t *p = (uint8_t *)buf;
    size_t got = 0u;
    while (got < n) {
        if (cancel && slime_cancel_token_is_cancelled(cancel)) return -3;
        if (has_deadline || cancel) {
            int wait_ms = 50;
            if (has_deadline) {
                uint64_t cur = now_ms();
                if (cur >= deadline_ms) return -2;
                uint64_t rem = deadline_ms - cur;
                if (!cancel) wait_ms = rem > 60000u ? 60000 : (int)rem;
                else if (rem < (uint64_t)wait_ms) wait_ms = (int)rem;
            }
            struct pollfd pfd = { fd, POLLIN, 0 };
            int pr = poll(&pfd, 1, wait_ms);
            if (pr < 0) { if (errno == EINTR) continue; return -1; }
            if (pr == 0) continue;
        }
        ssize_t r = use_rw ? read(fd, p + got, n - got) : recv(fd, p + got, n - got, 0);
        if (r < 0) { if (errno == EINTR) continue; return -1; }
        if (r == 0) return -1;
        got += (size_t)r;
    }
    return 0;
}

static void apply_limits(const SlimeSandboxLimits *lim) {
    struct rlimit rl = { 0, 0 };
    (void)setrlimit(RLIMIT_CORE, &rl);
    if (!lim) return;
    if (lim->max_memory_bytes > 0u) {
        rl.rlim_cur = rl.rlim_max = (rlim_t)lim->max_memory_bytes;
        /* Best-effort: macOS ignores/rejects RLIMIT_AS on some kernels. */
        (void)setrlimit(RLIMIT_AS, &rl);
    }
    if (lim->max_cpu_secs > 0u) { rl.rlim_cur = rl.rlim_max = (rlim_t)lim->max_cpu_secs; (void)setrlimit(RLIMIT_CPU, &rl); }
    if (lim->max_open_files > 0u) { rl.rlim_cur = rl.rlim_max = (rlim_t)lim->max_open_files; (void)setrlimit(RLIMIT_NOFILE, &rl); }
}

static void close_inherited_fds(int keep_fd) {
    struct rlimit rl;
    long max_fd = 1024;
    if (getrlimit(RLIMIT_NOFILE, &rl) == 0 && rl.rlim_cur != RLIM_INFINITY) {
        if (rl.rlim_cur > 0 && rl.rlim_cur < 65536) max_fd = (long)rl.rlim_cur;
        else if (rl.rlim_cur >= 65536) max_fd = 65536;
    }
    for (int fd = 3; fd < (int)max_fd; fd++) { if (fd != keep_fd) close(fd); }
}

static uint32_t apply_os_confinement(uint32_t flags, int *out_ok) {
    uint32_t need = flags & (SLIME_SANDBOX_CONFINE_FS | SLIME_SANDBOX_CONFINE_NET);
    if (need == 0u) {
        *out_ok = 1;
        return 0u;
    }
#ifdef __linux__
    uint32_t applied = 0u;
    int fs_ok = !(need & SLIME_SANDBOX_CONFINE_FS);
    int net_ok = !(need & SLIME_SANDBOX_CONFINE_NET);
    if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0) {
        *out_ok = 0;
        return 0u;
    }
#ifdef __NR_landlock_create_ruleset
    int landlock_unsupported = 0;
    if (need & SLIME_SANDBOX_CONFINE_FS) {
        errno = 0;
        long abi = syscall(__NR_landlock_create_ruleset, NULL, 0, LANDLOCK_CREATE_RULESET_VERSION);
        if (abi <= 0) {
            if (errno == ENOSYS || errno == EOPNOTSUPP) landlock_unsupported = 1;
        } else {
            struct landlock_ruleset_attr attr;
            memset(&attr, 0, sizeof(attr));
            attr.handled_access_fs =
                LANDLOCK_ACCESS_FS_EXECUTE | LANDLOCK_ACCESS_FS_WRITE_FILE |
                LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_READ_DIR |
                LANDLOCK_ACCESS_FS_REMOVE_DIR | LANDLOCK_ACCESS_FS_REMOVE_FILE |
                LANDLOCK_ACCESS_FS_MAKE_CHAR | LANDLOCK_ACCESS_FS_MAKE_DIR |
                LANDLOCK_ACCESS_FS_MAKE_REG | LANDLOCK_ACCESS_FS_MAKE_SOCK |
                LANDLOCK_ACCESS_FS_MAKE_FIFO | LANDLOCK_ACCESS_FS_MAKE_BLOCK |
                LANDLOCK_ACCESS_FS_MAKE_SYM;
#ifdef LANDLOCK_ACCESS_FS_REFER
            if (abi >= 2) attr.handled_access_fs |= LANDLOCK_ACCESS_FS_REFER;
#endif
#ifdef LANDLOCK_ACCESS_FS_TRUNCATE
            if (abi >= 3) attr.handled_access_fs |= LANDLOCK_ACCESS_FS_TRUNCATE;
#endif
            int lfd = (int)syscall(__NR_landlock_create_ruleset, &attr, sizeof(attr), 0);
            if (lfd >= 0) {
                if (syscall(__NR_landlock_restrict_self, lfd, 0) == 0) { applied |= SLIME_SANDBOX_APPLIED_LANDLOCK; fs_ok = 1; }
                close(lfd);
            }
        }
    }
#else
    int landlock_unsupported = 1;
#endif
#if defined(__x86_64__) || defined(__aarch64__)
    {
        struct sock_filter f[160];
        size_t n = 0u;
#if defined(__x86_64__)
        const uint32_t arch = AUDIT_ARCH_X86_64;
#else
        const uint32_t arch = AUDIT_ARCH_AARCH64;
#endif
        f[n++] = (struct sock_filter)BPF_STMT(BPF_LD | BPF_W | BPF_ABS, (uint32_t)offsetof(struct seccomp_data, arch));
        f[n++] = (struct sock_filter)BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, arch, 1, 0);
        f[n++] = (struct sock_filter)BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS);
        f[n++] = (struct sock_filter)BPF_STMT(BPF_LD | BPF_W | BPF_ABS, (uint32_t)offsetof(struct seccomp_data, nr));
#if defined(__x86_64__)
        f[n++] = (struct sock_filter)BPF_JUMP(BPF_JMP | BPF_JGE | BPF_K, 0x40000000u, 0, 1);
        f[n++] = (struct sock_filter)BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | EPERM);
#endif
#define DENY_NR(sysnr, errv) do { if (n + 2u < 160u) { f[n++] = (struct sock_filter)BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, (uint32_t)(sysnr), 0, 1); f[n++] = (struct sock_filter)BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | (uint32_t)(errv)); } } while (0)
        DENY_NR(SYS_execve, EPERM); DENY_NR(SYS_ptrace, EPERM);
#ifdef SYS_execveat
        DENY_NR(SYS_execveat, EPERM);
#endif
#ifdef SYS_io_uring_setup
        DENY_NR(SYS_io_uring_setup, EPERM);
#endif
        if (need & SLIME_SANDBOX_CONFINE_NET) {
            DENY_NR(SYS_socket, EPERM); DENY_NR(SYS_socketpair, EPERM); DENY_NR(SYS_connect, EPERM);
            DENY_NR(SYS_bind, EPERM); DENY_NR(SYS_listen, EPERM); DENY_NR(SYS_accept, EPERM);
            DENY_NR(SYS_sendto, EPERM); DENY_NR(SYS_recvfrom, EPERM); DENY_NR(SYS_sendmsg, EPERM); DENY_NR(SYS_recvmsg, EPERM);
#ifdef SYS_accept4
            DENY_NR(SYS_accept4, EPERM);
#endif
#ifdef SYS_sendmmsg
            DENY_NR(SYS_sendmmsg, EPERM);
#endif
#ifdef SYS_recvmmsg
            DENY_NR(SYS_recvmmsg, EPERM);
#endif
        }
        if (need & SLIME_SANDBOX_CONFINE_FS) {
            DENY_NR(SYS_openat, EACCES); DENY_NR(SYS_unlinkat, EACCES); DENY_NR(SYS_renameat, EACCES);
            DENY_NR(SYS_mkdirat, EACCES); DENY_NR(SYS_symlinkat, EACCES); DENY_NR(SYS_linkat, EACCES);
            DENY_NR(SYS_fchmod, EACCES); DENY_NR(SYS_fchmodat, EACCES); DENY_NR(SYS_fchown, EACCES);
            DENY_NR(SYS_fchownat, EACCES); DENY_NR(SYS_utimensat, EACCES); DENY_NR(SYS_truncate, EACCES);
            DENY_NR(SYS_ftruncate, EACCES); DENY_NR(SYS_mknodat, EACCES);
#ifdef SYS_open
            DENY_NR(SYS_open, EACCES);
#endif
#ifdef SYS_openat2
            DENY_NR(SYS_openat2, EACCES);
#endif
#ifdef SYS_creat
            DENY_NR(SYS_creat, EACCES);
#endif
#ifdef SYS_unlink
            DENY_NR(SYS_unlink, EACCES);
#endif
#ifdef SYS_rmdir
            DENY_NR(SYS_rmdir, EACCES);
#endif
#ifdef SYS_rename
            DENY_NR(SYS_rename, EACCES);
#endif
#ifdef SYS_renameat2
            DENY_NR(SYS_renameat2, EACCES);
#endif
#ifdef SYS_mkdir
            DENY_NR(SYS_mkdir, EACCES);
#endif
#ifdef SYS_symlink
            DENY_NR(SYS_symlink, EACCES);
#endif
#ifdef SYS_link
            DENY_NR(SYS_link, EACCES);
#endif
#ifdef SYS_chmod
            DENY_NR(SYS_chmod, EACCES);
#endif
#ifdef SYS_fchmodat2
            DENY_NR(SYS_fchmodat2, EACCES);
#endif
#ifdef SYS_chown
            DENY_NR(SYS_chown, EACCES);
#endif
#ifdef SYS_lchown
            DENY_NR(SYS_lchown, EACCES);
#endif
#ifdef SYS_utimes
            DENY_NR(SYS_utimes, EACCES);
#endif
#ifdef SYS_futimesat
            DENY_NR(SYS_futimesat, EACCES);
#endif
#ifdef SYS_mknod
            DENY_NR(SYS_mknod, EACCES);
#endif
#ifdef SYS_open_by_handle_at
            DENY_NR(SYS_open_by_handle_at, EACCES);
#endif
#ifdef SYS_name_to_handle_at
            DENY_NR(SYS_name_to_handle_at, EACCES);
#endif
        }
#undef DENY_NR
        f[n++] = (struct sock_filter)BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW);
        struct sock_fprog prog = { (unsigned short)n, f };
        if (prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &prog) == 0) {
            applied |= SLIME_SANDBOX_APPLIED_SECCOMP;
            if (landlock_unsupported) fs_ok = 1;
            net_ok = 1;
        }
    }
#endif
    *out_ok = (fs_ok && net_ok) ? 1 : 0;
    return applied;
#elif defined(__APPLE__)
    const char *profile =
        (need == (SLIME_SANDBOX_CONFINE_FS | SLIME_SANDBOX_CONFINE_NET))
            ? "(version 1)(allow default)(deny file-read-data (subpath \"/\"))(deny file-write*)(deny process-exec)(deny network*)"
            : (need & SLIME_SANDBOX_CONFINE_FS)
                ? "(version 1)(allow default)(deny file-read-data (subpath \"/\"))(deny file-write*)(deny process-exec)"
                : "(version 1)(allow default)(deny network*)";
    char *errbuf = NULL;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    int rc = sandbox_init(profile, 0, &errbuf);
    if (errbuf) {
        sandbox_free_error(errbuf);
    }
#pragma clang diagnostic pop
    if (rc == 0) {
        *out_ok = 1;
        return SLIME_SANDBOX_APPLIED_SEATBELT;
    }
    *out_ok = 0;
    return 0u;
#else
    *out_ok = 0;
    return 0u;
#endif
}

static void child_loop(
    int fd,
    uint32_t max_frame,
    const SlimeSandboxLimits *limits,
    SlimeSandboxHandlerFn handler,
    void *ctx) {
    (void)setpgid(0, 0);
    (void)signal(SIGPIPE, SIG_IGN);
    close_inherited_fds(fd);
    uint32_t cflags = limits ? limits->confine_flags : 0u;
    int confine_ok = 1;
    uint32_t applied = apply_os_confinement(cflags, &confine_ok);
    apply_limits(limits);
    uint8_t *req_buf = (uint8_t *)malloc(max_frame);
    uint8_t *resp_buf = (uint8_t *)malloc(max_frame);
    if (!req_buf || !resp_buf) { free(req_buf); free(resp_buf); close(fd); _exit(125); }
    uint32_t ack[2] = { applied, (uint32_t)confine_ok };
    if (write_all(fd, ack, sizeof(ack), 1) != 0 || ((cflags & SLIME_SANDBOX_CONFINE_STRICT) && !confine_ok)) {
        free(req_buf); free(resp_buf); close(fd); _exit(124);
    }
    for (;;) {
        SandboxFrameHdr hdr;
        int rc = read_all_deadline(fd, &hdr, sizeof(hdr), 0u, 0, NULL, 1);
        if (rc != 0 || hdr.op == SLIME_SANDBOX_OP_SHUTDOWN) {
            break;
        }
        if (hdr.len > max_frame) {
            SandboxFrameHdr out_hdr;
            out_hdr.op = hdr.op;
            out_hdr.seq = hdr.seq;
            out_hdr.status = SLIME_ABI_ERR_BUFFER_TOO_SMALL;
            out_hdr.len = 0u;
            (void)write_all(fd, &out_hdr, sizeof(out_hdr), 1);
            break;
        }
        if (hdr.len > 0u) {
            rc = read_all_deadline(fd, req_buf, hdr.len, 0u, 0, NULL, 1);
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
        if (write_all(fd, &out_hdr, sizeof(out_hdr), 1) != 0) {
            break;
        }
        if (resp_len > 0u && write_all(fd, resp_buf, resp_len, 1) != 0) {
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
    uint32_t ack[2] = { 0u, 0u };
    int ack_rc = read_all_deadline(sb->fd, ack, sizeof(ack), now_ms() + (uint64_t)timeout_ms, 1, NULL, 0);
    if (ack_rc != 0) {
        sb->child_crashed = 1u;
        kill_and_reap(sb);
        set_sb_err(out_err, SLIME_ABI_ERR_PANIC, 0u, "sandbox child failed during startup");
        return SLIME_ABI_ERR_PANIC;
    }
    sb->applied_confinement = ack[0];
    if (limits && (limits->confine_flags & SLIME_SANDBOX_CONFINE_STRICT) && ack[1] == 0u) {
        sb->child_crashed = 1u;
        kill_and_reap(sb);
        set_sb_err(out_err, SLIME_ABI_ERR_INVALID_ARG, 0u, "OS sandbox confinement unavailable");
        return SLIME_ABI_ERR_INVALID_ARG;
    }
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
    if (write_all(sb->fd, &hdr, sizeof(hdr), 0) != 0 ||
        (req_len > 0u && write_all(sb->fd, req_ptr, req_len, 0) != 0)) {
        sb->child_crashed = 1u;
        kill_and_reap(sb);
        set_sb_err(out_err, SLIME_ABI_ERR_PANIC, 0u, "sandbox worker crashed on send");
        return SLIME_ABI_ERR_PANIC;
    }
    uint64_t deadline = now_ms() + (uint64_t)sb->call_timeout_ms;
    SandboxFrameHdr resp_hdr;
    int rc = read_all_deadline(sb->fd, &resp_hdr, sizeof(resp_hdr), deadline, 1, cancel, 0);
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
            if (read_all_deadline(sb->fd, sink, chunk, deadline, 1, NULL, 0) != 0) {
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
        rc = read_all_deadline(sb->fd, resp_buf, resp_hdr.len, deadline, 1, cancel, 0);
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
        (void)write_all(sb->fd, &shut, sizeof(shut), 0);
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
