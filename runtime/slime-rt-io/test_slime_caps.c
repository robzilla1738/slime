/* Regression tests for slime_cap_fs.c and slime_cap_net.c grant parsing and path validation. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_io_v1.h"

#include <assert.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

#ifndef PATH_MAX
#define PATH_MAX 4096
#endif

extern uint32_t slime_cap_fs_open(const uint8_t *path, uint64_t len, uint32_t mode, uint64_t *out_h);
extern uint32_t slime_cap_fs_file_close(uint64_t h);
extern uint32_t slime_cap_fs_stat(const uint8_t *path, uint64_t len, uint64_t out_meta[4]);
extern uint32_t slime_cap_net_tcp_listen(uint32_t ip_be, uint32_t port, uint64_t *out_h);
extern uint32_t slime_cap_net_tcplistener_close(uint64_t h);

static void run_child(void (*fn)(void)) {
    pid_t pid = fork();
    assert(pid >= 0);
    if (pid == 0) {
        fn();
        _exit(0);
    }
    int status = 0;
    assert(waitpid(pid, &status, 0) == pid);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

static char g_root[PATH_MAX];
static const char *g_ro_val = NULL;
static int g_expect_ro = 0;
static const char *g_net_val = NULL;
static int g_expect_listen_ok = 0;

static void check_fs_ro_and_paths(void) {
    assert(setenv("SLIME_GRANT_FS_ROOT", g_root, 1) == 0);
    if (g_ro_val) {
        assert(setenv("SLIME_GRANT_FS_RO", g_ro_val, 1) == 0);
    } else {
        assert(unsetenv("SLIME_GRANT_FS_RO") == 0);
    }
    uint64_t h = 0;
    uint32_t mode = SLIME_FS_OPEN_READ | SLIME_FS_OPEN_WRITE | SLIME_FS_OPEN_CREATE;
    uint32_t rc = slime_cap_fs_open((const uint8_t *)"probe.txt", 9, mode, &h);
    if (g_expect_ro) {
        assert(rc == SLIME_IO_ERR_PERMISSION_DENIED);
    } else {
        assert(rc == SLIME_IO_OK);
        assert(slime_cap_fs_file_close(h) == SLIME_IO_OK);
    }

    uint8_t embedded[] = { 'a', '\0', 'b' };
    assert(slime_cap_fs_stat(embedded, sizeof(embedded), NULL) == SLIME_IO_ERR_INVALID_INPUT);

    char *too_long = (char *)malloc(PATH_MAX);
    assert(too_long);
    memset(too_long, 'x', PATH_MAX);
    assert(slime_cap_fs_stat((const uint8_t *)too_long, PATH_MAX, NULL) == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_cap_fs_stat((const uint8_t *)too_long, PATH_MAX - 1, NULL) != SLIME_IO_ERR_INVALID_INPUT);
    free(too_long);
}

static void check_net_grant(void) {
    assert(setenv("SLIME_GRANT_NET", g_net_val, 1) == 0);
    uint64_t h = 0;
    uint32_t loopback = (127u << 24) | 1u;
    uint32_t rc = slime_cap_net_tcp_listen(loopback, 0u, &h);
    if (g_expect_listen_ok) {
        assert(rc == SLIME_IO_OK);
        assert(slime_cap_net_tcplistener_close(h) == SLIME_IO_OK);
    } else {
        assert(rc == SLIME_IO_ERR_PERMISSION_DENIED);
    }
}

int main(void) {
    char tmpl[] = "/tmp/slime_caps_root_XXXXXX";
    char *root = mkdtemp(tmpl);
    assert(root && strlen(root) < sizeof(g_root));
    strcpy(g_root, root);

    const struct {
        const char *val;
        int expect_ro;
    } fs_cases[] = {
        { NULL, 0 },
        { "", 0 },
        { "0", 0 },
        { "1", 1 },
        { "true", 1 },
        { "yes", 1 },
    };
    for (size_t i = 0; i < sizeof(fs_cases) / sizeof(fs_cases[0]); i++) {
        g_ro_val = fs_cases[i].val;
        g_expect_ro = fs_cases[i].expect_ro;
        run_child(check_fs_ro_and_paths);
    }

    char probe_path[PATH_MAX];
    int n = snprintf(probe_path, sizeof(probe_path), "%s/probe.txt", g_root);
    assert(n > 0 && (size_t)n < sizeof(probe_path));
    unlink(probe_path);
    rmdir(g_root);

    const struct {
        const char *val;
        int expect_ok;
    } net_cases[] = {
        { "127.0.0.1:0", 0 },
        { "127.0.0.1:", 0 },
        { "127.0.0.1:+8080", 0 },
        { "127.0.0.1: 8080", 0 },
        { "loopback", 1 },
    };
    for (size_t i = 0; i < sizeof(net_cases) / sizeof(net_cases[0]); i++) {
        g_net_val = net_cases[i].val;
        g_expect_listen_ok = net_cases[i].expect_ok;
        run_child(check_net_grant);
    }

    printf("ALL runtime/slime-rt-io capability safety tests passed.\n");
    return 0;
}
