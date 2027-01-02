/*
 * Standalone Linux Landlock + seccomp-bpf launcher for confined bindgen/clang runs.
 *
 * Usage:
 *   slime-bindgen-sandbox [--ro PATH]... [--rw PATH]... -- PROGRAM [ARGS...]
 *
 * Security contract (fail-closed):
 * - Calls PR_SET_NO_NEW_PRIVS, installs a strict Landlock filesystem ruleset
 *   (ABI >= 1 required; exits 126 if unavailable or rejected), and installs a
 *   seccomp-bpf filter denying all network, ptrace, and io_uring syscalls.
 * - Unlike runtime/slime-rt-abi/slime_sandbox.c, execve/execveat stay allowed so
 *   compiler drivers (clang, clang++, ld.lld) can spawn subtools under the same
 *   confinement inherited across exec.
 * - Paths outside --ro/--rw are denied for both reads and writes with EACCES.
 * - Device/socket creation (MAKE_CHAR/BLOCK/FIFO/SOCK) stays denied even in --rw.
 */

#define _GNU_SOURCE

#include <errno.h>
#include <fcntl.h>
#include <linux/audit.h>
#include <linux/filter.h>
#include <linux/landlock.h>
#include <linux/seccomp.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

#ifndef O_PATH
#define O_PATH 010000000
#endif

typedef struct PathRule {
    const char *path;
    int writable;
} PathRule;

static void die(int code, const char *msg, const char *detail) {
    if (detail) {
        fprintf(stderr, "slime-bindgen-sandbox: %s: %s\n", msg, detail);
    } else {
        fprintf(stderr, "slime-bindgen-sandbox: %s\n", msg);
    }
    exit(code);
}

static uint64_t landlock_handled_fs(long abi) {
    uint64_t handled =
        LANDLOCK_ACCESS_FS_EXECUTE | LANDLOCK_ACCESS_FS_WRITE_FILE |
        LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_READ_DIR |
        LANDLOCK_ACCESS_FS_REMOVE_DIR | LANDLOCK_ACCESS_FS_REMOVE_FILE |
        LANDLOCK_ACCESS_FS_MAKE_CHAR | LANDLOCK_ACCESS_FS_MAKE_DIR |
        LANDLOCK_ACCESS_FS_MAKE_REG | LANDLOCK_ACCESS_FS_MAKE_SOCK |
        LANDLOCK_ACCESS_FS_MAKE_FIFO | LANDLOCK_ACCESS_FS_MAKE_BLOCK |
        LANDLOCK_ACCESS_FS_MAKE_SYM;
#ifdef LANDLOCK_ACCESS_FS_REFER
    if (abi >= 2) handled |= LANDLOCK_ACCESS_FS_REFER;
#endif
#ifdef LANDLOCK_ACCESS_FS_TRUNCATE
    if (abi >= 3) handled |= LANDLOCK_ACCESS_FS_TRUNCATE;
#endif
    return handled;
}

static long apply_landlock(const PathRule *rules, size_t count) {
    if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0) {
        die(126, "prctl(PR_SET_NO_NEW_PRIVS) failed", strerror(errno));
    }
    long abi = syscall(__NR_landlock_create_ruleset, NULL, 0, LANDLOCK_CREATE_RULESET_VERSION);
    if (abi < 1) {
        die(126, "Landlock unavailable or unsupported", strerror(errno));
    }
    uint64_t handled = landlock_handled_fs(abi);
    struct landlock_ruleset_attr attr;
    memset(&attr, 0, sizeof(attr));
    attr.handled_access_fs = handled;

    int ruleset_fd = (int)syscall(__NR_landlock_create_ruleset, &attr, sizeof(attr), 0);
    if (ruleset_fd < 0) {
        die(126, "landlock_create_ruleset failed", strerror(errno));
    }

    uint64_t ro_dir = LANDLOCK_ACCESS_FS_EXECUTE | LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_READ_DIR;
    uint64_t ro_file = LANDLOCK_ACCESS_FS_EXECUTE | LANDLOCK_ACCESS_FS_READ_FILE;
    uint64_t rw_dir = handled & ~(
        (uint64_t)LANDLOCK_ACCESS_FS_MAKE_CHAR |
        (uint64_t)LANDLOCK_ACCESS_FS_MAKE_BLOCK |
        (uint64_t)LANDLOCK_ACCESS_FS_MAKE_FIFO |
        (uint64_t)LANDLOCK_ACCESS_FS_MAKE_SOCK);
    uint64_t rw_file = LANDLOCK_ACCESS_FS_EXECUTE | LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_WRITE_FILE;
#ifdef LANDLOCK_ACCESS_FS_TRUNCATE
    if (abi >= 3) rw_file |= LANDLOCK_ACCESS_FS_TRUNCATE;
#endif

    for (size_t i = 0; i < count; i++) {
        int fd = open(rules[i].path, O_PATH | O_CLOEXEC);
        if (fd < 0) {
            int saved = errno;
            close(ruleset_fd);
            die(126, rules[i].path, strerror(saved));
        }
        struct stat st;
        if (fstat(fd, &st) != 0) {
            int saved = errno;
            close(fd);
            close(ruleset_fd);
            die(126, rules[i].path, strerror(saved));
        }
        struct landlock_path_beneath_attr beneath;
        memset(&beneath, 0, sizeof(beneath));
        beneath.parent_fd = fd;
        if (S_ISDIR(st.st_mode)) {
            beneath.allowed_access = (rules[i].writable ? rw_dir : ro_dir) & handled;
        } else {
            beneath.allowed_access = (rules[i].writable ? rw_file : ro_file) & handled;
        }
        if (syscall(__NR_landlock_add_rule, ruleset_fd, LANDLOCK_RULE_PATH_BENEATH, &beneath, 0) != 0) {
            int saved = errno;
            close(fd);
            close(ruleset_fd);
            die(126, rules[i].path, strerror(saved));
        }
        close(fd);
    }

    if (syscall(__NR_landlock_restrict_self, ruleset_fd, 0) != 0) {
        int saved = errno;
        close(ruleset_fd);
        die(126, "landlock_restrict_self failed", strerror(saved));
    }
    close(ruleset_fd);
    return abi;
}

static void apply_seccomp(long landlock_abi) {
#if !defined(__x86_64__) && !defined(__aarch64__)
    die(126, "unsupported seccomp architecture", NULL);
#else
    struct sock_filter f[64];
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

#define DENY_NR(sysnr) do { \
    if (n + 2u >= sizeof(f) / sizeof(f[0])) die(126, "seccomp filter overflow", NULL); \
    f[n++] = (struct sock_filter)BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, (uint32_t)(sysnr), 0, 1); \
    f[n++] = (struct sock_filter)BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | EPERM); \
} while (0)

    DENY_NR(SYS_ptrace);
#ifdef SYS_io_uring_setup
    DENY_NR(SYS_io_uring_setup);
#endif
    /* LANDLOCK_ACCESS_FS_TRUNCATE requires ABI >= 3 (Linux 6.2+). On older kernels,
     * deny path-based truncate syscalls so --ro and out-of-scope files cannot be wiped. */
    if (landlock_abi < 3) {
#ifdef SYS_truncate
        DENY_NR(SYS_truncate);
#endif
#ifdef SYS_truncate64
        DENY_NR(SYS_truncate64);
#endif
    }
    DENY_NR(SYS_socket);
    DENY_NR(SYS_socketpair);
    DENY_NR(SYS_connect);
    DENY_NR(SYS_bind);
    DENY_NR(SYS_listen);
    DENY_NR(SYS_accept);
#ifdef SYS_accept4
    DENY_NR(SYS_accept4);
#endif
    DENY_NR(SYS_sendto);
    DENY_NR(SYS_recvfrom);
    DENY_NR(SYS_sendmsg);
    DENY_NR(SYS_recvmsg);
#ifdef SYS_sendmmsg
    DENY_NR(SYS_sendmmsg);
#endif
#ifdef SYS_recvmmsg
    DENY_NR(SYS_recvmmsg);
#endif
#undef DENY_NR

    f[n++] = (struct sock_filter)BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW);
    struct sock_fprog prog = { (unsigned short)n, f };
    if (prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &prog) != 0) {
        die(126, "prctl(PR_SET_SECCOMP) failed", strerror(errno));
    }
#endif
}

int main(int argc, char **argv) {
    PathRule *rules = NULL;
    size_t count = 0u;
    size_t cap = 0u;
    int cmd_idx = -1;

    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--") == 0) {
            cmd_idx = i + 1;
            break;
        }
        int writable = 0;
        if (strcmp(argv[i], "--ro") == 0) {
            writable = 0;
        } else if (strcmp(argv[i], "--rw") == 0) {
            writable = 1;
        } else {
            free(rules);
            die(2, "unknown option", argv[i]);
        }
        if (i + 1 >= argc || argv[i + 1][0] == '\0') {
            free(rules);
            die(2, "missing non-empty path after option", argv[i]);
        }
        if (count == cap) {
            size_t next = cap == 0u ? 16u : cap * 2u;
            if (next < cap || next > SIZE_MAX / sizeof(*rules)) {
                free(rules);
                die(2, "too many rules", NULL);
            }
            PathRule *grown = (PathRule *)realloc(rules, next * sizeof(*rules));
            if (!grown) {
                free(rules);
                die(2, "out of memory", NULL);
            }
            rules = grown;
            cap = next;
        }
        rules[count].path = argv[++i];
        rules[count].writable = writable;
        count++;
    }

    if (cmd_idx < 0 || cmd_idx >= argc || argv[cmd_idx][0] == '\0') {
        free(rules);
        die(2, "usage: slime-bindgen-sandbox [--ro PATH]... [--rw PATH]... -- PROGRAM [ARGS...]", NULL);
    }

    long landlock_abi = apply_landlock(rules, count);
    free(rules);
    apply_seccomp(landlock_abi);

    execvp(argv[cmd_idx], &argv[cmd_idx]);
    die(127, argv[cmd_idx], strerror(errno));
}
