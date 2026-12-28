/* Regression and security tests for slime_cap_fs.c, slime_cap_net.c, and slime_net_v1.c. */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_io_v1.h"

#include <arpa/inet.h>
#include <assert.h>
#include <limits.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

#ifndef PATH_MAX
#define PATH_MAX 4096
#endif

extern uint32_t slime_cap_fs_open(const uint8_t *path, uint64_t len, uint32_t mode, uint64_t *out_h);
extern uint32_t slime_cap_fs_file_close(uint64_t h);
extern uint32_t slime_cap_fs_stat(const uint8_t *path, uint64_t len, uint64_t out_meta[4]);
extern uint32_t slime_cap_net_tcp_listen(uint32_t ip_be, uint32_t port, uint64_t *out_h);
extern uint32_t slime_cap_net_tcp_listen_addr(const uint8_t *addr, uint64_t len, uint64_t *out_h);
extern uint32_t slime_cap_net_tcp_connect(uint32_t ip_be, uint32_t port, uint64_t dl, uint64_t *out_h);
extern uint32_t slime_cap_net_tcp_connect_host(
    const uint8_t *host, uint64_t host_len, uint32_t port, uint64_t dl, uint64_t *out_h);
extern uint32_t slime_cap_net_tcplistener_local_addr(uint64_t h, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcplistener_accept(
    uint64_t h, uint64_t dl, uint64_t *out_stream, uint32_t out_addr[2]);
extern uint32_t slime_cap_net_tcpstream_read(
    uint64_t h, uint8_t *buf, uint64_t cap, uint64_t dl, uint64_t *out_n);
extern uint32_t slime_cap_net_tcpstream_write(
    uint64_t h, const uint8_t *buf, uint64_t len, uint64_t dl, uint64_t *out_n);
extern uint32_t slime_cap_net_tcpstream_close(uint64_t h);
extern uint32_t slime_cap_net_tcplistener_close(uint64_t h);
extern slime_io_err_t slime_net_v1_tcp_connect_host_with_addrs(
    slime_net_v1_t *net,
    const char *host,
    size_t host_len,
    uint32_t port,
    const struct sockaddr_storage *addrs,
    size_t addr_count,
    uint64_t deadline_ns,
    uint64_t *out_stream);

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
    if (g_net_val) {
        assert(setenv("SLIME_GRANT_NET", g_net_val, 1) == 0);
    } else {
        assert(unsetenv("SLIME_GRANT_NET") == 0);
    }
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

static void check_net_listen_connect_separation_and_ipv6(void) {
    /* listen grant must NOT authorize connect; connect grant must NOT authorize listen. */
    assert(setenv("SLIME_GRANT_NET", "listen:0.0.0.0:*,connect:[::1]:9999", 1) == 0);
    uint64_t h = 0;
    assert(slime_cap_net_tcp_listen(0u, 0u, &h) == SLIME_IO_OK);
    assert(slime_cap_net_tcplistener_close(h) == SLIME_IO_OK);
    assert(slime_cap_net_tcp_connect((127u << 24) | 1u, 9999u, 0u, &h) == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_cap_net_tcp_listen_addr((const uint8_t *)"[::1]:0", 7u, &h) == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_cap_net_tcp_connect_host((const uint8_t *)"api.example.com", 15u, 443u, 0u, &h)
           == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_cap_net_tcp_connect_host((const uint8_t *)"2130706433", 10u, 80u, 0u, &h)
           == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_cap_net_tcp_connect_host((const uint8_t *)"0177.0.0.1", 10u, 80u, 0u, &h)
           == SLIME_IO_ERR_INVALID_INPUT);
    assert(slime_cap_net_tcp_connect_host((const uint8_t *)"127.1", 5u, 80u, 0u, &h)
           == SLIME_IO_ERR_INVALID_INPUT);
}

static void check_net_ipv6_loopback_roundtrip(void) {
    assert(setenv("SLIME_GRANT_NET", "loopback", 1) == 0);
    uint64_t l = 0;
    uint32_t rc = slime_cap_net_tcp_listen_addr((const uint8_t *)"[::1]:0", 7u, &l);
    if (rc != SLIME_IO_OK) {
        /* Host lacks IPv6 loopback; skip live socket step cleanly. */
        return;
    }
    uint32_t addr[2] = { 0, 0 };
    assert(slime_cap_net_tcplistener_local_addr(l, addr) == SLIME_IO_OK);
    assert(addr[1] > 0u);
    uint64_t cli = 0, srv = 0;
    assert(slime_cap_net_tcp_connect_host((const uint8_t *)"::1", 3u, addr[1], UINT64_MAX, &cli) == SLIME_IO_OK);
    uint32_t peer[2] = { 0, 0 };
    assert(slime_cap_net_tcplistener_accept(l, UINT64_MAX, &srv, peer) == SLIME_IO_OK);
    uint64_t wn = 0, rn = 0;
    assert(slime_cap_net_tcpstream_write(cli, (const uint8_t *)"hi6", 3u, UINT64_MAX, &wn) == SLIME_IO_OK && wn == 3u);
    uint8_t buf[8];
    assert(slime_cap_net_tcpstream_read(srv, buf, sizeof(buf), UINT64_MAX, &rn) == SLIME_IO_OK && rn == 3u);
    assert(memcmp(buf, "hi6", 3u) == 0);
    assert(slime_cap_net_tcpstream_close(cli) == SLIME_IO_OK);
    assert(slime_cap_net_tcpstream_close(srv) == SLIME_IO_OK);
    assert(slime_cap_net_tcplistener_close(l) == SLIME_IO_OK);

    /* Hostname "localhost" is denied by hostname anti-SSRF even when granted. */
    slime_net_v1_t *n = NULL;
    assert(slime_net_v1_create_with_grant("connect:localhost:8080", 8u, &n) == SLIME_IO_OK);
    uint64_t out_s = 0;
    assert(slime_net_v1_tcp_connect_host(n, "localhost", 9u, 8080u, UINT64_MAX, &out_s)
           == SLIME_IO_ERR_PERMISSION_DENIED);
    slime_net_v1_destroy(n);
}

static struct sockaddr_storage make_ip_ss(const char *ip_s, uint16_t port) {
    struct sockaddr_storage ss;
    memset(&ss, 0, sizeof(ss));
    struct in_addr v4;
    if (inet_pton(AF_INET, ip_s, &v4) == 1) {
        struct sockaddr_in *sin = (struct sockaddr_in *)&ss;
        sin->sin_family = AF_INET;
        sin->sin_addr = v4;
        sin->sin_port = htons(port);
        return ss;
    }
    struct in6_addr v6;
    assert(inet_pton(AF_INET6, ip_s, &v6) == 1);
    struct sockaddr_in6 *sin6 = (struct sockaddr_in6 *)&ss;
    sin6->sin6_family = AF_INET6;
    sin6->sin6_addr = v6;
    sin6->sin6_port = htons(port);
    return ss;
}

static void check_ssrf_blocklist_and_mixed_addrs(void) {
    slime_net_v1_t *n = NULL;
    assert(slime_net_v1_create_with_grant("connect:API.Example.COM.:443", 8u, &n) == SLIME_IO_OK);

    const char *forbidden[] = {
        "0.0.0.0", "10.0.0.1", "100.64.0.1", "127.0.0.1", "169.254.169.254",
        "172.16.0.1", "192.0.0.1", "192.168.1.1", "198.18.0.1", "224.0.0.1",
        "240.0.0.1", "255.255.255.255", "::", "::1", "::127.0.0.1",
        "::ffff:127.0.0.1", "::ffff:7f00:1", "::ffff:10.0.0.1",
        "::ffff:169.254.169.254", "::ffff:0:127.0.0.1",
        "64:ff9b::127.0.0.1", "64:ff9b:1::1", "100::1", "2001::1",
        "2002:7f00:0001::1", "fc00::1", "fd12::1", "fe80::1", "fec0::1", "ff02::1",
    };
    uint64_t out_s = 0;
    for (size_t i = 0; i < sizeof(forbidden) / sizeof(forbidden[0]); i++) {
        struct sockaddr_storage ss = make_ip_ss(forbidden[i], 443u);
        assert(slime_net_v1_tcp_connect_host_with_addrs(
                   n, "api.example.com", 15u, 443u, &ss, 1u, 0u, &out_s)
               == SLIME_IO_ERR_PERMISSION_DENIED);
    }

    /* Mixed public + private MUST be refused whole. */
    struct sockaddr_storage mixed[2];
    mixed[0] = make_ip_ss("93.184.216.34", 443u);
    mixed[1] = make_ip_ss("::ffff:127.0.0.1", 443u);
    assert(slime_net_v1_tcp_connect_host_with_addrs(
               n, "api.example.com", 15u, 443u, mixed, 2u, 0u, &out_s)
           == SLIME_IO_ERR_PERMISSION_DENIED);

    /* Wrong host/port denied even with public IP. */
    struct sockaddr_storage pub = make_ip_ss("93.184.216.34", 443u);
    assert(slime_net_v1_tcp_connect_host_with_addrs(
               n, "evil.example.com", 16u, 443u, &pub, 1u, 0u, &out_s)
           == SLIME_IO_ERR_PERMISSION_DENIED);
    assert(slime_net_v1_tcp_connect_host_with_addrs(
               n, "api.example.com", 15u, 80u, &pub, 1u, 0u, &out_s)
           == SLIME_IO_ERR_PERMISSION_DENIED);

    slime_net_v1_destroy(n);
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
        { NULL, 0 },
        { "", 0 },
        { "127.0.0.1:0", 0 },
        { "127.0.0.1:", 0 },
        { "127.0.0.1:+8080", 0 },
        { "127.0.0.1: 8080", 0 },
        { "loopback,bogus", 0 },
        { "listen:0.0.0.0:*", 0 },
        { "connect:127.0.0.1:*", 0 },
        { "loopback", 1 },
        { "listen:127.0.0.1:*", 1 },
    };
    for (size_t i = 0; i < sizeof(net_cases) / sizeof(net_cases[0]); i++) {
        g_net_val = net_cases[i].val;
        g_expect_listen_ok = net_cases[i].expect_ok;
        run_child(check_net_grant);
    }

    run_child(check_net_listen_connect_separation_and_ipv6);
    run_child(check_net_ipv6_loopback_roundtrip);
    check_ssrf_blocklist_and_mixed_addrs();

    printf("ALL runtime/slime-rt-io capability safety tests passed.\n");
    return 0;
}
