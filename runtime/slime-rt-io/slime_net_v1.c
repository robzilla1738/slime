#if defined(_WIN32) && defined(_MSC_VER)
#include "slime_win32.h"
#endif
/*
 * Versioned v0.0.7 C11 grant-enforced TCP Net ABI (`slime_net_v1_*`).
 *
 * Enforces explicit listen/connect grants (IPv4, IPv6, and port-scoped hostnames),
 * single-lookup DNS resolution with anti-SSRF private/loopback/link-local/unspecified
 * filtering (preventing TOCTOU DNS rebinding), bounded connection limits, absolute
 * monotonic deadlines (`poll(2)`), half-close (`SHUT_WR`), hard reset (`SO_LINGER`),
 * and generational logical handle IDs (never raw FDs or pointers).
 * Contains ZERO Fs/HTTP/WS/TLS symbols.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_io_v1.h"

#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
#if defined(__APPLE__) || defined(__FreeBSD__) || defined(__OpenBSD__) || defined(__NetBSD__)
#include <sys/event.h>
#define SLIME_NET_KQUEUE 1
#elif defined(__linux__)
#include <sys/epoll.h>
#define SLIME_NET_EPOLL 1
#endif

#define SLIME_MAX_GRANT_RULES 1024u
#define SLIME_MAX_ADDR_LEN 320u

static uint64_t net_now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static slime_io_err_t map_net_errno(int e) {
    switch (e) {
        case EACCES:
        case EPERM: return SLIME_IO_ERR_PERMISSION_DENIED;
        case EAGAIN:
#if EWOULDBLOCK != EAGAIN
        case EWOULDBLOCK:
#endif
            return SLIME_IO_ERR_WOULD_BLOCK;
        case ECONNREFUSED: return SLIME_IO_ERR_CONN_REFUSED;
        case ECONNRESET:
        case EPIPE: return SLIME_IO_ERR_CONN_RESET;
        case ETIMEDOUT: return SLIME_IO_ERR_TIMED_OUT;
        case EINVAL: return SLIME_IO_ERR_INVALID_INPUT;
        case EMFILE:
        case ENFILE: return SLIME_IO_ERR_LIMIT_EXCEEDED;
        default: return SLIME_IO_ERR_IO;
    }
}

static int ascii_is_digit(char c) { return c >= '0' && c <= '9'; }
static int ascii_is_hex(char c) {
    return ascii_is_digit(c) || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
}
static int ascii_is_alnum(char c) {
    return ascii_is_digit(c) || (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
}
static char ascii_to_lower(char c) {
    return (c >= 'A' && c <= 'Z') ? (char)(c + ('a' - 'A')) : c;
}

static int all_zero(const uint8_t *p, size_t n) {
    for (size_t i = 0; i < n; i++) {
        if (p[i] != 0u) return 0;
    }
    return 1;
}

static int is_forbidden_ipv4(const uint8_t ip[4]) {
    uint8_t a = ip[0], b = ip[1], c = ip[2];
    if (a == 0u) return 1;                                    /* 0.0.0.0/8 */
    if (a == 10u) return 1;                                   /* 10.0.0.0/8 */
    if (a == 100u && b >= 64u && b <= 127u) return 1;         /* 100.64.0.0/10 */
    if (a == 127u) return 1;                                  /* 127.0.0.0/8 */
    if (a == 169u && b == 254u) return 1;                     /* 169.254.0.0/16 */
    if (a == 172u && b >= 16u && b <= 31u) return 1;          /* 172.16.0.0/12 */
    if (a == 192u && b == 0u && c == 0u) return 1;            /* 192.0.0.0/24 */
    if (a == 192u && b == 168u) return 1;                     /* 192.168.0.0/16 */
    if (a == 198u && (b == 18u || b == 19u)) return 1;        /* 198.18.0.0/15 */
    if (a >= 224u) return 1;                                  /* 224/4 + 240/4 */
    return 0;
}

static int is_forbidden_ipv6(const uint8_t ip[16]) {
    if (all_zero(ip, 12u)) return 1;                          /* ::/96 */
    if (all_zero(ip, 10u) && ip[10] == 0xffu && ip[11] == 0xffu) {
        return is_forbidden_ipv4(ip + 12);                    /* ::ffff:0:0/96 */
    }
    if (all_zero(ip, 8u) && ip[8] == 0xffu && ip[9] == 0xffu && ip[10] == 0u && ip[11] == 0u) {
        return is_forbidden_ipv4(ip + 12);                    /* ::ffff:0:0:0/96 */
    }
    if (ip[0] == 0x00u && ip[1] == 0x64u && ip[2] == 0xffu && ip[3] == 0x9bu && all_zero(ip + 4, 8u)) {
        return is_forbidden_ipv4(ip + 12);                    /* 64:ff9b::/96 */
    }
    if (ip[0] == 0x00u && ip[1] == 0x64u && ip[2] == 0xffu && ip[3] == 0x9bu && ip[4] == 0x00u && ip[5] == 0x01u) {
        return 1;                                             /* 64:ff9b:1::/48 */
    }
    if (ip[0] == 0x01u && ip[1] == 0x00u && all_zero(ip + 2, 6u)) {
        return 1;                                             /* 100::/64 */
    }
    if (ip[0] == 0x20u && ip[1] == 0x01u && ip[2] == 0x00u && ip[3] == 0x00u) {
        return 1;                                             /* 2001::/32 Teredo */
    }
    if (ip[0] == 0x20u && ip[1] == 0x02u) {
        return is_forbidden_ipv4(ip + 2);                     /* 2002::/16 6to4 */
    }
    if ((ip[0] & 0xfeu) == 0xfcu) return 1;                   /* fc00::/7 ULA */
    if (ip[0] == 0xfeu && (ip[1] & 0xc0u) == 0x80u) return 1; /* fe80::/10 link-local */
    if (ip[0] == 0xfeu && (ip[1] & 0xc0u) == 0xc0u) return 1; /* fec0::/10 site-local */
    if (ip[0] == 0xffu) return 1;                             /* ff00::/8 multicast */
    return 0;
}

static int is_forbidden_sockaddr(const struct sockaddr *sa) {
    if (!sa) return 1;
    if (sa->sa_family == AF_INET) {
        const struct sockaddr_in *sin = (const struct sockaddr_in *)sa;
        uint8_t ip[4];
        memcpy(ip, &sin->sin_addr.s_addr, 4u);
        return is_forbidden_ipv4(ip);
    }
    if (sa->sa_family == AF_INET6) {
        const struct sockaddr_in6 *sin6 = (const struct sockaddr_in6 *)sa;
        return is_forbidden_ipv6(sin6->sin6_addr.s6_addr);
    }
    return 1; /* Fail closed on unknown address families. */
}

static int parse_ipv4_strict(const char *s, size_t len, uint8_t out[4]) {
    size_t pos = 0;
    for (int oct = 0; oct < 4; oct++) {
        if (pos >= len || !ascii_is_digit(s[pos])) return 0;
        if (s[pos] == '0' && pos + 1 < len && ascii_is_digit(s[pos + 1])) return 0;
        unsigned val = 0;
        size_t digits = 0;
        while (pos < len && ascii_is_digit(s[pos])) {
            val = val * 10u + (unsigned)(s[pos] - '0');
            if (++digits > 3u || val > 255u) return 0;
            pos++;
        }
        out[oct] = (uint8_t)val;
        if (oct < 3) {
            if (pos >= len || s[pos] != '.') return 0;
            pos++;
        }
    }
    return pos == len;
}

static int parse_ipv6_strict(const char *s, size_t len, uint8_t out[16]) {
    if (len < 2u || len > 45u) return 0;
    char buf[46];
    for (size_t i = 0; i < len; i++) {
        char c = s[i];
        if (!ascii_is_hex(c) && c != ':' && c != '.') return 0;
        buf[i] = c;
    }
    buf[len] = '\0';
    return inet_pton(AF_INET6, buf, out) == 1;
}

static int parse_bracketed_or_v4(const char *s, size_t len, int *out_is_v6, uint8_t out_ip[16]) {
    if (len >= 4u && s[0] == '[' && s[len - 1u] == ']') {
        *out_is_v6 = 1;
        return parse_ipv6_strict(s + 1, len - 2u, out_ip);
    }
    if (memchr(s, ':', len) != NULL || memchr(s, '%', len) != NULL) return 0;
    *out_is_v6 = 0;
    memset(out_ip, 0, 16u);
    return parse_ipv4_strict(s, len, out_ip);
}

static int parse_host_ip_literal(const char *s, size_t len, int *out_is_v6, uint8_t out_ip[16]) {
    if (parse_bracketed_or_v4(s, len, out_is_v6, out_ip)) return 1;
    if (memchr(s, '%', len) || memchr(s, '[', len) || memchr(s, ']', len)) return 0;
    *out_is_v6 = 1;
    return parse_ipv6_strict(s, len, out_ip);
}

static int parse_port_strict(const char *s, size_t len, int allow_zero, uint16_t *out_port) {
    if (len == 0u || len > 5u) return 0;
    unsigned val = 0;
    for (size_t i = 0; i < len; i++) {
        if (!ascii_is_digit(s[i])) return 0;
        val = val * 10u + (unsigned)(s[i] - '0');
        if (val > 65535u) return 0;
    }
    if (!allow_zero && val == 0u) return 0;
    *out_port = (uint16_t)val;
    return 1;
}

static int normalize_hostname_c(const char *raw, size_t len, char *out, size_t out_cap) {
    if (!raw || len == 0u) return 0;
    for (size_t i = 0; i < len; i++) {
        unsigned char c = (unsigned char)raw[i];
        if (c <= 0x20u || c >= 0x7fu) return 0;
    }
    if (raw[len - 1u] == '.') len--;
    if (len == 0u || len > 253u || len + 1u > out_cap) return 0;

    size_t pos = 0;
    size_t last_start = 0;
    size_t last_len = 0;
    while (pos < len) {
        size_t lstart = pos;
        while (pos < len && raw[pos] != '.') pos++;
        size_t llen = pos - lstart;
        if (llen == 0u || llen > 63u) return 0;
        if (raw[lstart] == '-' || raw[lstart + llen - 1u] == '-') return 0;
        for (size_t i = 0; i < llen; i++) {
            char c = raw[lstart + i];
            if (!ascii_is_alnum(c) && c != '-') return 0;
            out[lstart + i] = ascii_to_lower(c);
        }
        if (pos < len) {
            out[pos] = '.';
            pos++;
            if (pos == len) return 0; /* trailing double dot */
        }
        last_start = lstart;
        last_len = llen;
    }
    out[len] = '\0';

    /* Reject obfuscated numeric/octal/hex IPv4 forms (e.g. 2130706433, 0177.0.0.1, 0x7f000001, 127.1). */
    int all_digits = 1;
    for (size_t i = 0; i < last_len; i++) {
        if (!ascii_is_digit(out[last_start + i])) { all_digits = 0; break; }
    }
    if (all_digits) return 0;
    if (last_len > 2u && out[last_start] == '0' && out[last_start + 1u] == 'x') {
        int all_hex = 1;
        for (size_t i = 2u; i < last_len; i++) {
            if (!ascii_is_hex(out[last_start + i])) { all_hex = 0; break; }
        }
        if (all_hex) return 0;
    }
    return 1;
}

static int parse_ip_port_str(
    const char *raw, size_t len, int *out_is_v6, uint8_t out_ip[16], uint16_t *out_port) {
    if (!raw || len == 0u || len > SLIME_MAX_ADDR_LEN) return 0;
    for (size_t i = 0; i < len; i++) {
        unsigned char c = (unsigned char)raw[i];
        if (c <= 0x20u || c >= 0x7fu) return 0;
    }
    if (raw[0] == '[') {
        const char *rb = (const char *)memchr(raw, ']', len);
        if (!rb || (size_t)(rb - raw) + 2u >= len || rb[1] != ':') return 0;
        size_t ip_len = (size_t)(rb - (raw + 1));
        size_t port_off = (size_t)(rb - raw) + 2u;
        *out_is_v6 = 1;
        return parse_ipv6_strict(raw + 1, ip_len, out_ip)
            && parse_port_strict(raw + port_off, len - port_off, 1, out_port);
    }
    const char *colon = NULL;
    for (size_t i = len; i > 0u; i--) {
        if (raw[i - 1u] == ':') { colon = raw + (i - 1u); break; }
    }
    if (!colon) return 0;
    size_t ip_len = (size_t)(colon - raw);
    size_t port_off = ip_len + 1u;
    *out_is_v6 = 0;
    memset(out_ip, 0, 16u);
    return parse_ipv4_strict(raw, ip_len, out_ip)
        && parse_port_strict(raw + port_off, len - port_off, 1, out_port);
}

static int split_grant_host_port(
    const char *rest, size_t len,
    const char **out_host, size_t *out_host_len,
    int *out_any_port, uint16_t *out_port) {
    if (len == 0u) return 0;
    const char *port_ptr = NULL;
    size_t port_len = 0;
    if (rest[0] == '[') {
        const char *rb = (const char *)memchr(rest, ']', len);
        if (!rb || (size_t)(rb - rest) + 2u >= len || rb[1] != ':') return 0;
        *out_host = rest;
        *out_host_len = (size_t)(rb - rest) + 1u;
        port_ptr = rb + 2;
        port_len = len - (size_t)(port_ptr - rest);
    } else {
        const char *colon = NULL;
        for (size_t i = len; i > 0u; i--) {
            if (rest[i - 1u] == ':') { colon = rest + (i - 1u); break; }
        }
        if (!colon) return 0;
        *out_host = rest;
        *out_host_len = (size_t)(colon - rest);
        port_ptr = colon + 1;
        port_len = len - (size_t)(port_ptr - rest);
    }
    if (port_len == 1u && port_ptr[0] == '*') {
        *out_any_port = 1;
        *out_port = 0u;
        return 1;
    }
    *out_any_port = 0;
    return parse_port_strict(port_ptr, port_len, 0, out_port);
}

static int set_nonblock(int fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0) return -1;
    return fcntl(fd, F_SETFL, flags | O_NONBLOCK);
}

static void disable_sigpipe(int fd) {
#ifdef SO_NOSIGPIPE
    int one = 1;
    (void)setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, (socklen_t)sizeof(one));
#else
    (void)fd;
#endif
}

static void to_sin(slime_sockaddr_t a, struct sockaddr_in *sin) {
    memset(sin, 0, sizeof(*sin));
    sin->sin_family = AF_INET;
    sin->sin_port = htons(a.port);
    memcpy(&sin->sin_addr.s_addr, a.ip, 4);
}

static void to_ss(int is_v6, const uint8_t ip[16], uint16_t port, struct sockaddr_storage *ss, socklen_t *slen) {
    memset(ss, 0, sizeof(*ss));
    if (is_v6) {
        struct sockaddr_in6 *sin6 = (struct sockaddr_in6 *)ss;
        sin6->sin6_family = AF_INET6;
        sin6->sin6_port = htons(port);
        memcpy(sin6->sin6_addr.s6_addr, ip, 16u);
        *slen = (socklen_t)sizeof(*sin6);
    } else {
        struct sockaddr_in *sin = (struct sockaddr_in *)ss;
        sin->sin_family = AF_INET;
        sin->sin_port = htons(port);
        memcpy(&sin->sin_addr.s_addr, ip, 4u);
        *slen = (socklen_t)sizeof(*sin);
    }
}

static slime_sockaddr_t from_ss(const struct sockaddr_storage *ss) {
    slime_sockaddr_t a;
    memset(&a, 0, sizeof(a));
    if (ss->ss_family == AF_INET) {
        const struct sockaddr_in *sin = (const struct sockaddr_in *)ss;
        memcpy(a.ip, &sin->sin_addr.s_addr, 4u);
        a.port = ntohs(sin->sin_port);
    } else if (ss->ss_family == AF_INET6) {
        const struct sockaddr_in6 *sin6 = (const struct sockaddr_in6 *)ss;
        const uint8_t *b = sin6->sin6_addr.s6_addr;
        if (all_zero(b, 10u) && b[10] == 0xffu && b[11] == 0xffu) {
            memcpy(a.ip, b + 12, 4u);
        }
        a.port = ntohs(sin6->sin6_port);
    }
    return a;
}

typedef enum {
    NET_HOST_IPV4 = 1,
    NET_HOST_IPV6 = 2,
    NET_HOST_NAME = 3
} net_host_kind_t;

typedef struct {
    net_host_kind_t kind;
    uint8_t ip[16];
    char *host;
    uint16_t port;
    int any_port;
} net_rule_t;

#define SLIME_NET_TAG_CHAN        0u
#define SLIME_NET_TAG_LISTENER    1u
#define SLIME_NET_TAG_STREAM_BASE 2u

typedef struct {
    pthread_mutex_t mu;
    int used;
    int exhausted;
    uint32_t gen;
    int fd;
    int write_closed;
    _Atomic uint8_t want_write;
    uint8_t watched_events;
    int watched_fd;
} net_slot_t;

struct slime_net_v1 {
    pthread_mutex_t mu;
    pthread_mutex_t reactor_mu;
    _Atomic uint8_t reactor_busy;
    int reactor_fd;
    const void *reactor_chan_ptr;
    int reactor_chan_fd;
    uint64_t reactor_listener_handle;
    int reactor_listener_fd;
    uint32_t *slot_to_vec;
    uint64_t *slot_wait_gen;
    uint64_t *slot_seen_gen;
    uint64_t cur_wait_gen;
    uint64_t cur_seen_gen;
    uint8_t wait_prio;
    size_t next_listener_hint;
    size_t next_stream_hint;
    net_rule_t *listen_rules;
    size_t listen_count;
    net_rule_t *connect_rules;
    size_t connect_count;
    size_t max_conns;
    _Atomic size_t live_listeners;
    _Atomic size_t live_streams;
    net_slot_t *listeners;
    net_slot_t *streams;
};

static void free_rules(net_rule_t *rules, size_t count) {
    if (!rules) return;
    for (size_t i = 0; i < count; i++) free(rules[i].host);
    free(rules);
}

static int push_rule(net_rule_t **arr, size_t *count, const net_rule_t *rule) {
    if (*count >= SLIME_MAX_GRANT_RULES) return 0;
    net_rule_t *next = (net_rule_t *)realloc(*arr, (*count + 1u) * sizeof(net_rule_t));
    if (!next) return 0;
    *arr = next;
    (*arr)[*count] = *rule;
    (*count)++;
    return 1;
}

static int add_ip_rule(net_rule_t **arr, size_t *count, int is_v6, const uint8_t ip[16], int any_port, uint16_t port) {
    net_rule_t r;
    memset(&r, 0, sizeof(r));
    r.kind = is_v6 ? NET_HOST_IPV6 : NET_HOST_IPV4;
    memcpy(r.ip, ip, is_v6 ? 16u : 4u);
    r.port = port;
    r.any_port = any_port;
    return push_rule(arr, count, &r);
}

static int add_loopback_rules(slime_net_v1_t *n, int any_port, uint16_t port, int include_v6) {
    uint8_t v4[16];
    memset(v4, 0, sizeof(v4));
    v4[0] = 127u; v4[3] = 1u;
    if (!add_ip_rule(&n->listen_rules, &n->listen_count, 0, v4, any_port, port)) return 0;
    if (!add_ip_rule(&n->connect_rules, &n->connect_count, 0, v4, any_port, port)) return 0;
    if (include_v6) {
        uint8_t v6[16];
        memset(v6, 0, sizeof(v6));
        v6[15] = 1u;
        if (!add_ip_rule(&n->listen_rules, &n->listen_count, 1, v6, any_port, port)) return 0;
        if (!add_ip_rule(&n->connect_rules, &n->connect_count, 1, v6, any_port, port)) return 0;
    }
    return 1;
}

static int parse_grant_entry(slime_net_v1_t *n, const char *raw, size_t len) {
    if (len == 0u) return 0;
    for (size_t i = 0; i < len; i++) {
        unsigned char c = (unsigned char)raw[i];
        if (c <= 0x20u || c >= 0x7fu) return 0;
    }
    if (len == 8u && memcmp(raw, "loopback", 8u) == 0) {
        return add_loopback_rules(n, 1, 0u, 1);
    }
    if (len > 10u && memcmp(raw, "127.0.0.1:", 10u) == 0) {
        uint16_t port = 0u;
        if (!parse_port_strict(raw + 10u, len - 10u, 0, &port)) return 0;
        return add_loopback_rules(n, 0, port, 0);
    }
    if (len > 7u && memcmp(raw, "listen:", 7u) == 0) {
        const char *host_s = NULL;
        size_t host_len = 0u;
        int any_port = 0;
        uint16_t port = 0u;
        if (!split_grant_host_port(raw + 7u, len - 7u, &host_s, &host_len, &any_port, &port)) return 0;
        int is_v6 = 0;
        uint8_t ip[16];
        if (!parse_bracketed_or_v4(host_s, host_len, &is_v6, ip)) return 0;
        return add_ip_rule(&n->listen_rules, &n->listen_count, is_v6, ip, any_port, port);
    }
    if (len > 8u && memcmp(raw, "connect:", 8u) == 0) {
        const char *host_s = NULL;
        size_t host_len = 0u;
        int any_port = 0;
        uint16_t port = 0u;
        if (!split_grant_host_port(raw + 8u, len - 8u, &host_s, &host_len, &any_port, &port)) return 0;
        int is_v6 = 0;
        uint8_t ip[16];
        if (parse_bracketed_or_v4(host_s, host_len, &is_v6, ip)) {
            return add_ip_rule(&n->connect_rules, &n->connect_count, is_v6, ip, any_port, port);
        }
        char norm[256];
        if (!normalize_hostname_c(host_s, host_len, norm, sizeof(norm))) return 0;
        size_t nlen = strlen(norm);
        char *dup = (char *)malloc(nlen + 1u);
        if (!dup) return 0;
        memcpy(dup, norm, nlen + 1u);
        net_rule_t r;
        memset(&r, 0, sizeof(r));
        r.kind = NET_HOST_NAME;
        r.host = dup;
        r.port = port;
        r.any_port = any_port;
        if (!push_rule(&n->connect_rules, &n->connect_count, &r)) {
            free(dup);
            return 0;
        }
        return 1;
    }
    return 0;
}

static int rules_match_ip(
    const net_rule_t *rules, size_t count, int is_v6, const uint8_t ip[16], uint16_t port) {
    net_host_kind_t want = is_v6 ? NET_HOST_IPV6 : NET_HOST_IPV4;
    size_t cmp_len = is_v6 ? 16u : 4u;
    for (size_t i = 0; i < count; i++) {
        const net_rule_t *r = &rules[i];
        if (r->kind != want) continue;
        if (!r->any_port && r->port != port) continue;
        if (memcmp(r->ip, ip, cmp_len) == 0) return 1;
    }
    return 0;
}

static int rules_match_host(
    const net_rule_t *rules, size_t count, const char *norm_host, uint16_t port) {
    for (size_t i = 0; i < count; i++) {
        const net_rule_t *r = &rules[i];
        if (r->kind != NET_HOST_NAME || !r->host) continue;
        if (!r->any_port && r->port != port) continue;
        if (strcmp(r->host, norm_host) == 0) return 1;
    }
    return 0;
}

static int alloc_net_slot(net_slot_t *arr, size_t cap, size_t *hint, int fd, uint64_t *out_handle) {
    size_t start = hint ? (*hint % cap) : 0;
    for (size_t off = 0; off < cap; off++) {
        size_t i = (start + off) % cap;
        net_slot_t *s = &arr[i];
        pthread_mutex_lock(&s->mu);
        if (!s->used && !s->exhausted) {
            if (s->gen == 0) s->gen = 1;
            s->used = 1;
            s->fd = fd;
            s->write_closed = 0;
            atomic_store_explicit(&s->want_write, 0, memory_order_relaxed);
            s->watched_events = 0;
            s->watched_fd = -1;
            uint64_t h = slime_handle_pack((uint32_t)(i + 1), s->gen);
            pthread_mutex_unlock(&s->mu);
            if (hint) *hint = (i + 1) % cap;
            *out_handle = h;
            return 1;
        }
        pthread_mutex_unlock(&s->mu);
    }
    return 0;
}

static _Atomic(slime_net_wait_fn) g_wait_hook = NULL;
static _Atomic(slime_net_wait_many_fn) g_wait_many_hook = NULL;

void slime_net_v1_set_wait_hook(slime_net_wait_fn hook) {
    atomic_store_explicit(&g_wait_hook, hook, memory_order_release);
}

void slime_net_v1_set_wait_many_hook(slime_net_wait_many_fn hook) {
    atomic_store_explicit(&g_wait_many_hook, hook, memory_order_release);
}

static void reactor_watch_fd_locked(slime_net_v1_t *n, int fd, uint8_t prev_events, uint8_t events, uint64_t tag) {
    if (n->reactor_fd < 0 || fd < 0) return;
#if defined(SLIME_NET_KQUEUE)
    struct kevent kev[2];
    int k = 0;
    if ((events & SLIME_EV_READ) && !(prev_events & SLIME_EV_READ)) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_READ, EV_ADD | EV_ENABLE, 0, 0, (void *)(uintptr_t)tag);
    } else if (!(events & SLIME_EV_READ) && (prev_events & SLIME_EV_READ)) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_READ, EV_DELETE, 0, 0, NULL);
    }
    if ((events & SLIME_EV_WRITE) && !(prev_events & SLIME_EV_WRITE)) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_WRITE, EV_ADD | EV_ENABLE, 0, 0, (void *)(uintptr_t)tag);
    } else if (!(events & SLIME_EV_WRITE) && (prev_events & SLIME_EV_WRITE)) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_WRITE, EV_DELETE, 0, 0, NULL);
    }
    if (k > 0) (void)kevent(n->reactor_fd, kev, k, NULL, 0, NULL);
#elif defined(SLIME_NET_EPOLL)
    struct epoll_event ev;
    memset(&ev, 0, sizeof(ev));
    if (events & SLIME_EV_READ) ev.events |= EPOLLIN | EPOLLRDHUP;
    if (events & SLIME_EV_WRITE) ev.events |= EPOLLOUT;
    ev.data.u64 = tag;
    int op = (prev_events == 0) ? EPOLL_CTL_ADD : EPOLL_CTL_MOD;
    if (epoll_ctl(n->reactor_fd, op, fd, &ev) != 0) {
        if (op == EPOLL_CTL_ADD && errno == EEXIST) {
            (void)epoll_ctl(n->reactor_fd, EPOLL_CTL_MOD, fd, &ev);
        } else if (op == EPOLL_CTL_MOD && errno == ENOENT) {
            (void)epoll_ctl(n->reactor_fd, EPOLL_CTL_ADD, fd, &ev);
        }
    }
#else
    (void)prev_events; (void)events; (void)tag;
#endif
}

static void reactor_detach_fd_locked(slime_net_v1_t *n, int fd, uint8_t prev_events) {
    if (n->reactor_fd < 0 || fd < 0 || prev_events == 0) return;
#if defined(SLIME_NET_KQUEUE)
    struct kevent kev[2];
    int k = 0;
    if (prev_events & SLIME_EV_READ) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_READ, EV_DELETE, 0, 0, NULL);
    }
    if (prev_events & SLIME_EV_WRITE) {
        EV_SET(&kev[k++], (uintptr_t)fd, EVFILT_WRITE, EV_DELETE, 0, 0, NULL);
    }
    if (k > 0) (void)kevent(n->reactor_fd, kev, k, NULL, 0, NULL);
#elif defined(SLIME_NET_EPOLL)
    (void)epoll_ctl(n->reactor_fd, EPOLL_CTL_DEL, fd, NULL);
#endif
}

static int ensure_reactor_locked(slime_net_v1_t *n) {
#if defined(SLIME_NET_KQUEUE) || defined(SLIME_NET_EPOLL)
    if (n->reactor_fd >= 0) return 0;
#if defined(SLIME_NET_KQUEUE)
    int fd = kqueue();
    if (fd >= 0) {
        int fl = fcntl(fd, F_GETFD, 0);
        if (fl >= 0) (void)fcntl(fd, F_SETFD, fl | FD_CLOEXEC);
    }
#else
    int fd = epoll_create1(EPOLL_CLOEXEC);
#endif
    if (fd < 0) return -1;
    n->reactor_fd = fd;
    n->reactor_chan_fd = -1;
    n->reactor_listener_fd = -1;
    n->slot_to_vec = (uint32_t *)calloc(n->max_conns ? n->max_conns : 1u, sizeof(uint32_t));
    n->slot_wait_gen = (uint64_t *)calloc(n->max_conns ? n->max_conns : 1u, sizeof(uint64_t));
    n->slot_seen_gen = (uint64_t *)calloc(n->max_conns ? n->max_conns : 1u, sizeof(uint64_t));
    if (!n->slot_to_vec || !n->slot_wait_gen || !n->slot_seen_gen) {
        free(n->slot_to_vec); n->slot_to_vec = NULL;
        free(n->slot_wait_gen); n->slot_wait_gen = NULL;
        free(n->slot_seen_gen); n->slot_seen_gen = NULL;
        close(fd);
        n->reactor_fd = -1;
        return -1;
    }
    return 0;
#else
    (void)n;
    return -1;
#endif
}

/* Register before checking the queue: an earlier send is in the queue,
 * a later send signals the descriptor. Balance every prior registration. */
static int chan_recheck(const slime_wait_chan_t *chan, int *chan_active, void *out_msg) {
    if (!*chan_active || !chan) return 0;
    chan->wake_arm(chan->chan);
    int crc = chan->try_recv(chan->chan, out_msg);
    if (crc == 1) return 1;
    if (crc == -1) {
        chan->wake_disarm(chan->chan);
        *chan_active = 0;
        return -1;
    }
    return 0;
}

#if defined(SLIME_NET_KQUEUE) || defined(SLIME_NET_EPOLL)
static void reactor_disable_chan(slime_net_v1_t *net) {
    pthread_mutex_lock(&net->reactor_mu);
    if (net->reactor_chan_fd >= 0) {
        reactor_detach_fd_locked(net, net->reactor_chan_fd, SLIME_EV_READ);
        net->reactor_chan_fd = -1;
        net->reactor_chan_ptr = NULL;
    }
    pthread_mutex_unlock(&net->reactor_mu);
}

/* Idle streams stay registered between waits. Drop a removed stream on its
 * first stale event so level-triggered EOF cannot keep the reactor awake. */
static void reactor_drop_stream(slime_net_v1_t *net, size_t idx) {
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = &net->streams[idx];
    pthread_mutex_lock(&net->reactor_mu);
    reactor_detach_fd_locked(net, s->watched_fd, s->watched_events);
    pthread_mutex_unlock(&net->reactor_mu);
    s->watched_fd = -1;
    s->watched_events = 0;
    pthread_mutex_unlock(&net->mu);
}
#endif

static int wait_fd(int fd, short events, uint64_t deadline_ns, short *out_revents) {
    if (deadline_ns != 0) {
        slime_net_wait_fn hook = atomic_load_explicit(&g_wait_hook, memory_order_acquire);
        if (hook) {
            int hrc = hook(fd, events, deadline_ns, out_revents);
            if (hrc != 1) return hrc;
        }
    }
    for (;;) {
        int timeout_ms = -1;
        if (deadline_ns == 0) {
            timeout_ms = 0;
        } else if (deadline_ns != UINT64_MAX) {
            uint64_t now = net_now_ns();
            if (now >= deadline_ns) return -2; /* timed out */
            uint64_t rem_ms = (deadline_ns - now + 999999ULL) / 1000000ULL;
            timeout_ms = (rem_ms > 60000ULL) ? 60000 : (int)rem_ms;
        }
        struct pollfd pfd;
        pfd.fd = fd;
        pfd.events = events;
        pfd.revents = 0;
        int rc = poll(&pfd, 1, timeout_ms);
        if (rc < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (rc == 0) {
            if (deadline_ns == 0 || (deadline_ns != UINT64_MAX && net_now_ns() >= deadline_ns)) return -2;
            continue;
        }
        if (out_revents) *out_revents = pfd.revents;
        return 0;
    }
}

slime_io_err_t slime_net_v1_create_denied(slime_net_v1_t **out_net) {
    if (!out_net) return SLIME_IO_ERR_INVALID_INPUT;
    slime_net_v1_t *n = (slime_net_v1_t *)calloc(1, sizeof(*n));
    if (!n) return SLIME_IO_ERR_OTHER;
    n->reactor_fd = -1;
    n->reactor_chan_fd = -1;
    n->reactor_listener_fd = -1;
    atomic_init(&n->reactor_busy, 0u);
    if (pthread_mutex_init(&n->mu, NULL) != 0) { free(n); return SLIME_IO_ERR_OTHER; }
    if (pthread_mutex_init(&n->reactor_mu, NULL) != 0) {
        pthread_mutex_destroy(&n->mu);
        free(n);
        return SLIME_IO_ERR_OTHER;
    }
    *out_net = n;
    return SLIME_IO_OK;
}

static slime_io_err_t alloc_net_tables(slime_net_v1_t *n, size_t max_connections) {
    n->reactor_fd = -1;
    n->reactor_chan_fd = -1;
    n->reactor_listener_fd = -1;
    atomic_init(&n->reactor_busy, 0u);
    n->listeners = (net_slot_t *)calloc(max_connections, sizeof(net_slot_t));
    n->streams = (net_slot_t *)calloc(max_connections, sizeof(net_slot_t));
    if (!n->listeners || !n->streams) {
        free(n->listeners);
        free(n->streams);
        n->listeners = NULL;
        n->streams = NULL;
        return SLIME_IO_ERR_OTHER;
    }
    if (pthread_mutex_init(&n->mu, NULL) != 0) {
        free(n->listeners);
        free(n->streams);
        n->listeners = NULL;
        n->streams = NULL;
        return SLIME_IO_ERR_OTHER;
    }
    if (pthread_mutex_init(&n->reactor_mu, NULL) != 0) {
        pthread_mutex_destroy(&n->mu);
        free(n->listeners);
        free(n->streams);
        n->listeners = NULL;
        n->streams = NULL;
        return SLIME_IO_ERR_OTHER;
    }
    for (size_t i = 0; i < max_connections; i++) {
        (void)pthread_mutex_init(&n->listeners[i].mu, NULL);
        n->listeners[i].fd = -1;
        n->listeners[i].watched_fd = -1;
        (void)pthread_mutex_init(&n->streams[i].mu, NULL);
        n->streams[i].fd = -1;
        n->streams[i].watched_fd = -1;
    }
    n->max_conns = max_connections;
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_create_loopback(size_t max_connections, slime_net_v1_t **out_net) {
    if (!out_net || max_connections == 0) return SLIME_IO_ERR_INVALID_INPUT;
    slime_net_v1_t *n = (slime_net_v1_t *)calloc(1, sizeof(*n));
    if (!n) return SLIME_IO_ERR_OTHER;
    if (!add_loopback_rules(n, 1, 0u, 1) || alloc_net_tables(n, max_connections) != SLIME_IO_OK) {
        free_rules(n->listen_rules, n->listen_count);
        free_rules(n->connect_rules, n->connect_count);
        free(n);
        return SLIME_IO_ERR_OTHER;
    }
    *out_net = n;
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_create_with_grant(
    const char *grant_spec, size_t max_connections, slime_net_v1_t **out_net) {
    if (!out_net || max_connections == 0 || !grant_spec || grant_spec[0] == '\0') {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    slime_net_v1_t *n = (slime_net_v1_t *)calloc(1, sizeof(*n));
    if (!n) return SLIME_IO_ERR_OTHER;
    const char *p = grant_spec;
    for (;;) {
        const char *comma = strchr(p, ',');
        size_t len = comma ? (size_t)(comma - p) : strlen(p);
        if (!parse_grant_entry(n, p, len)) {
            free_rules(n->listen_rules, n->listen_count);
            free_rules(n->connect_rules, n->connect_count);
            free(n);
            return SLIME_IO_ERR_INVALID_INPUT;
        }
        if (!comma) break;
        p = comma + 1;
    }
    if (alloc_net_tables(n, max_connections) != SLIME_IO_OK) {
        free_rules(n->listen_rules, n->listen_count);
        free_rules(n->connect_rules, n->connect_count);
        free(n);
        return SLIME_IO_ERR_OTHER;
    }
    *out_net = n;
    return SLIME_IO_OK;
}

void slime_net_v1_destroy(slime_net_v1_t *net) {
    if (!net) return;
    if (net->reactor_fd >= 0) close(net->reactor_fd);
    free(net->slot_to_vec);
    free(net->slot_wait_gen);
    free(net->slot_seen_gen);
    if (net->listeners) {
        for (size_t i = 0; i < net->max_conns; i++) {
            if (net->listeners[i].used && net->listeners[i].fd >= 0) close(net->listeners[i].fd);
            pthread_mutex_destroy(&net->listeners[i].mu);
        }
        free(net->listeners);
    }
    if (net->streams) {
        for (size_t i = 0; i < net->max_conns; i++) {
            if (net->streams[i].used && net->streams[i].fd >= 0) close(net->streams[i].fd);
            pthread_mutex_destroy(&net->streams[i].mu);
        }
        free(net->streams);
    }
    free_rules(net->listen_rules, net->listen_count);
    free_rules(net->connect_rules, net->connect_count);
    pthread_mutex_destroy(&net->reactor_mu);
    pthread_mutex_destroy(&net->mu);
    free(net);
}

size_t slime_net_v1_live_listeners(const slime_net_v1_t *net) {
    if (!net) return 0;
    return atomic_load_explicit(&net->live_listeners, memory_order_acquire);
}

size_t slime_net_v1_live_streams(const slime_net_v1_t *net) {
    if (!net) return 0;
    return atomic_load_explicit(&net->live_streams, memory_order_acquire);
}

/* C-internal FD lookup used solely by slime_cap_tls.c (never exposed to Slime source). */
int slime_net_v1_internal_stream_fd(slime_net_v1_t *net, uint64_t stream) {
    if (!net || !net->streams || !slime_handle_valid(stream)) return -1;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return -1;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&s->mu);
    int fd = (s->used && !s->exhausted && s->gen == slime_handle_gen(stream)) ? s->fd : -1;
    pthread_mutex_unlock(&s->mu);
    return fd;
}

static slime_io_err_t listen_ss(
    slime_net_v1_t *net,
    int is_v6,
    const uint8_t ip[16],
    uint16_t port,
    uint64_t *out_listener,
    slime_sockaddr_t *out_bound) {
    if (!rules_match_ip(net->listen_rules, net->listen_count, is_v6, ip, port)) {
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    if (atomic_load_explicit(&net->live_listeners, memory_order_relaxed) >= net->max_conns) {
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    int fd = socket(is_v6 ? AF_INET6 : AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return map_net_errno(errno);
    int yes = 1;
    (void)setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, (socklen_t)sizeof(yes));
    if (is_v6) {
        (void)setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, &yes, (socklen_t)sizeof(yes));
    }
    disable_sigpipe(fd);
    struct sockaddr_storage ss;
    socklen_t slen = 0;
    to_ss(is_v6, ip, port, &ss, &slen);
    if (bind(fd, (struct sockaddr *)&ss, slen) != 0 || listen(fd, 1024) != 0 || set_nonblock(fd) != 0) {
        int e = errno;
        close(fd);
        return map_net_errno(e);
    }
    struct sockaddr_storage bound_ss;
    socklen_t blen = sizeof(bound_ss);
    if (getsockname(fd, (struct sockaddr *)&bound_ss, &blen) == 0 && out_bound) {
        *out_bound = from_ss(&bound_ss);
    }
    pthread_mutex_lock(&net->mu);
    if (atomic_load_explicit(&net->live_listeners, memory_order_relaxed) >= net->max_conns
        || !alloc_net_slot(net->listeners, net->max_conns, &net->next_listener_hint, fd, out_listener)) {
        pthread_mutex_unlock(&net->mu);
        close(fd);
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    atomic_fetch_add_explicit(&net->live_listeners, 1, memory_order_release);
    pthread_mutex_unlock(&net->mu);
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_tcp_listen(
    slime_net_v1_t *net,
    slime_sockaddr_t addr,
    uint64_t *out_listener,
    slime_sockaddr_t *out_bound) {
    if (!net || !out_listener) return SLIME_IO_ERR_INVALID_INPUT;
    uint8_t ip[16];
    memset(ip, 0, sizeof(ip));
    memcpy(ip, addr.ip, 4u);
    return listen_ss(net, 0, ip, addr.port, out_listener, out_bound);
}

slime_io_err_t slime_net_v1_tcp_listen_addr(
    slime_net_v1_t *net,
    const char *addr_str,
    size_t addr_len,
    uint64_t *out_listener,
    slime_sockaddr_t *out_bound) {
    if (!net || !out_listener || !addr_str) return SLIME_IO_ERR_INVALID_INPUT;
    int is_v6 = 0;
    uint8_t ip[16];
    uint16_t port = 0u;
    if (!parse_ip_port_str(addr_str, addr_len, &is_v6, ip, &port)) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    return listen_ss(net, is_v6, ip, port, out_listener, out_bound);
}

slime_io_err_t slime_net_v1_tcp_local_addr(
    const slime_net_v1_t *net,
    uint64_t listener,
    slime_sockaddr_t *out_addr) {
    if (!net || !out_addr) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->listeners || !slime_handle_valid(listener)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(listener);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *l = &((slime_net_v1_t *)net)->listeners[slot - 1u];
    pthread_mutex_lock(&l->mu);
    int fd = (l->used && !l->exhausted && l->gen == slime_handle_gen(listener)) ? l->fd : -1;
    pthread_mutex_unlock(&l->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    if (getsockname(fd, (struct sockaddr *)&ss, &slen) != 0) return map_net_errno(errno);
    *out_addr = from_ss(&ss);
    return SLIME_IO_OK;
}

#ifdef SLIME_STORE_RECORDING
extern _Atomic uint8_t slime_record_enabled;
extern int slime_runtime_record_replay_peer(uint16_t port);

/* A native proof owns one IPv4 loopback listener. Other listeners and
 * ordinary recorded runs accept clients exactly as production does. */
static int replay_peer(int fd, const struct sockaddr_storage *peer) {
    if (!atomic_load_explicit(&slime_record_enabled, memory_order_relaxed)) return 1;
    const char *value = getenv("SLIME_REPLAY_LISTENER");
    uint16_t port = 0;
    if (!value || !parse_port_strict(value, strlen(value), 0, &port)) return 1;
    struct sockaddr_storage local;
    socklen_t len = sizeof(local);
    if (getsockname(fd, (struct sockaddr *)&local, &len) != 0) return -1;
    static const uint8_t loopback[4] = {127, 0, 0, 1};
    slime_sockaddr_t addr = from_ss(&local);
    if (local.ss_family != AF_INET || addr.port != port || memcmp(addr.ip, loopback, 4u)) return 1;
    slime_sockaddr_t remote = from_ss(peer);
    if (peer->ss_family != AF_INET || memcmp(remote.ip, loopback, 4u)) return 0;
    return slime_runtime_record_replay_peer(remote.port);
}
#endif

slime_io_err_t slime_net_v1_tcp_accept(
    slime_net_v1_t *net,
    uint64_t listener,
    uint64_t deadline_ns,
    uint64_t *out_stream,
    slime_sockaddr_t *out_peer) {
    if (!net || !out_stream) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->listeners || !slime_handle_valid(listener)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t lslot = slime_handle_slot(listener);
    if (lslot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *l = &net->listeners[lslot - 1u];
    pthread_mutex_lock(&l->mu);
    int lfd = (l->used && !l->exhausted && l->gen == slime_handle_gen(listener)) ? l->fd : -1;
    pthread_mutex_unlock(&l->mu);
    if (lfd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    if (atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns) {
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    unsigned retries = 0;
    for (;;) {
        struct sockaddr_storage ss;
        socklen_t slen = sizeof(ss);
        int fd = accept(lfd, (struct sockaddr *)&ss, &slen);
        int e = fd < 0 ? errno : 0;
#ifdef SLIME_STORE_RECORDING
        if (fd >= 0) {
            int allowed = replay_peer(fd, &ss);
            if (allowed <= 0) {
                close(fd);
                if (allowed < 0) return SLIME_IO_ERR_IO;
                /* Use the same bounded retry path as a peer that hung up
                 * before accept. Never allocate or record a Slime handle. */
                fd = -1;
                e = ECONNABORTED;
            }
        }
#endif
        if (fd >= 0) {
            int yes = 1;
            disable_sigpipe(fd);
            (void)setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, (socklen_t)sizeof(yes));
            if (set_nonblock(fd) != 0) { int e = errno; close(fd); return map_net_errno(e); }
            pthread_mutex_lock(&net->mu);
            if (atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns
                || !alloc_net_slot(net->streams, net->max_conns, &net->next_stream_hint, fd, out_stream)) {
                pthread_mutex_unlock(&net->mu);
                close(fd);
                return SLIME_IO_ERR_LIMIT_EXCEEDED;
            }
            atomic_fetch_add_explicit(&net->live_streams, 1, memory_order_release);
            pthread_mutex_unlock(&net->mu);
            if (out_peer) *out_peer = from_ss(&ss);
            return SLIME_IO_OK;
        }
        if (e == EINTR || e == ECONNABORTED
#ifdef EPROTO
            || e == EPROTO
#endif
        ) {
            if (deadline_ns == 0) {
                if (++retries >= 32u) return SLIME_IO_ERR_WOULD_BLOCK;
            } else if (deadline_ns != UINT64_MAX && net_now_ns() >= deadline_ns) {
                return SLIME_IO_ERR_TIMED_OUT;
            }
            continue;
        }
        if (e != EAGAIN && e != EWOULDBLOCK) return map_net_errno(e);
        if (deadline_ns == 0) return SLIME_IO_ERR_WOULD_BLOCK;
        int w = wait_fd(lfd, POLLIN, deadline_ns, NULL);
        if (w == -2) return SLIME_IO_ERR_TIMED_OUT;
        if (w < 0) return map_net_errno(errno);
    }
}

static slime_io_err_t connect_one_ss(
    slime_net_v1_t *net,
    const struct sockaddr_storage *ss,
    socklen_t slen,
    uint64_t deadline_ns,
    uint64_t *out_stream) {
    if (atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns) {
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    int fd = socket(ss->ss_family, SOCK_STREAM, 0);
    if (fd < 0) return map_net_errno(errno);
    disable_sigpipe(fd);
    int yes = 1;
    (void)setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, (socklen_t)sizeof(yes));
    if (set_nonblock(fd) != 0) { int e = errno; close(fd); return map_net_errno(e); }
    if (connect(fd, (const struct sockaddr *)ss, slen) != 0) {
        if (errno != EINPROGRESS) {
            int e = errno;
            close(fd);
            return map_net_errno(e);
        }
        if (deadline_ns == 0) {
            close(fd);
            return SLIME_IO_ERR_WOULD_BLOCK;
        }
        int w = wait_fd(fd, POLLOUT, deadline_ns, NULL);
        if (w == -2) { close(fd); return SLIME_IO_ERR_TIMED_OUT; }
        if (w < 0) { int e = errno; close(fd); return map_net_errno(e); }
        int so_err = 0;
        socklen_t elen = sizeof(so_err);
        if (getsockopt(fd, SOL_SOCKET, SO_ERROR, &so_err, &elen) != 0 || so_err != 0) {
            close(fd);
            return map_net_errno(so_err ? so_err : errno);
        }
    }
    pthread_mutex_lock(&net->mu);
    if (atomic_load_explicit(&net->live_streams, memory_order_relaxed) >= net->max_conns
        || !alloc_net_slot(net->streams, net->max_conns, &net->next_stream_hint, fd, out_stream)) {
        pthread_mutex_unlock(&net->mu);
        close(fd);
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    atomic_fetch_add_explicit(&net->live_streams, 1, memory_order_release);
    pthread_mutex_unlock(&net->mu);
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_tcp_connect(
    slime_net_v1_t *net,
    slime_sockaddr_t addr,
    uint64_t deadline_ns,
    uint64_t *out_stream) {
    if (!net || !out_stream) return SLIME_IO_ERR_INVALID_INPUT;
    uint8_t ip[16];
    memset(ip, 0, sizeof(ip));
    memcpy(ip, addr.ip, 4u);
    if (!rules_match_ip(net->connect_rules, net->connect_count, 0, ip, addr.port)) {
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    struct sockaddr_in sin;
    to_sin(addr, &sin);
    struct sockaddr_storage ss;
    memset(&ss, 0, sizeof(ss));
    memcpy(&ss, &sin, sizeof(sin));
    return connect_one_ss(net, &ss, (socklen_t)sizeof(sin), deadline_ns, out_stream);
}

/* Validates EVERY resolved address against the anti-SSRF blocklist and connects
 * directly to the validated sockaddr list without re-resolving DNS. */
slime_io_err_t slime_net_v1_tcp_connect_host_with_addrs(
    slime_net_v1_t *net,
    const char *host,
    size_t host_len,
    uint32_t port,
    const struct sockaddr_storage *addrs,
    size_t addr_count,
    uint64_t deadline_ns,
    uint64_t *out_stream) {
    if (!net || !out_stream || !host || port == 0u || port > 65535u) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    char norm[256];
    if (!normalize_hostname_c(host, host_len, norm, sizeof(norm))) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    if (!rules_match_host(net->connect_rules, net->connect_count, norm, (uint16_t)port)) {
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    if (addr_count == 0u || !addrs) return SLIME_IO_ERR_NOT_FOUND;
    for (size_t i = 0; i < addr_count; i++) {
        if (is_forbidden_sockaddr((const struct sockaddr *)&addrs[i])) {
            return SLIME_IO_ERR_PERMISSION_DENIED;
        }
    }
    slime_io_err_t last_err = SLIME_IO_ERR_NOT_FOUND;
    for (size_t i = 0; i < addr_count; i++) {
        struct sockaddr_storage target = addrs[i];
        socklen_t slen = 0;
        if (target.ss_family == AF_INET) {
            ((struct sockaddr_in *)&target)->sin_port = htons((uint16_t)port);
            slen = (socklen_t)sizeof(struct sockaddr_in);
        } else if (target.ss_family == AF_INET6) {
            ((struct sockaddr_in6 *)&target)->sin6_port = htons((uint16_t)port);
            slen = (socklen_t)sizeof(struct sockaddr_in6);
        } else {
            return SLIME_IO_ERR_PERMISSION_DENIED;
        }
        last_err = connect_one_ss(net, &target, slen, deadline_ns, out_stream);
        if (last_err == SLIME_IO_OK || last_err == SLIME_IO_ERR_TIMED_OUT || last_err == SLIME_IO_ERR_LIMIT_EXCEEDED) {
            return last_err;
        }
    }
    return last_err;
}

slime_io_err_t slime_net_v1_tcp_connect_host(
    slime_net_v1_t *net,
    const char *host,
    size_t host_len,
    uint32_t port,
    uint64_t deadline_ns,
    uint64_t *out_stream) {
    if (!net || !out_stream || !host || host_len == 0u || port == 0u || port > 65535u) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    if (host_len > 254u) return SLIME_IO_ERR_INVALID_INPUT;
    for (size_t i = 0; i < host_len; i++) {
        if (host[i] == '\0') return SLIME_IO_ERR_INVALID_INPUT;
    }
    int is_v6 = 0;
    uint8_t ip[16];
    if (parse_host_ip_literal(host, host_len, &is_v6, ip)) {
        if (!rules_match_ip(net->connect_rules, net->connect_count, is_v6, ip, (uint16_t)port)) {
            return SLIME_IO_ERR_PERMISSION_DENIED;
        }
        struct sockaddr_storage ss;
        socklen_t slen = 0;
        to_ss(is_v6, ip, (uint16_t)port, &ss, &slen);
        return connect_one_ss(net, &ss, slen, deadline_ns, out_stream);
    }
    char norm[256];
    if (!normalize_hostname_c(host, host_len, norm, sizeof(norm))) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    /* Check grant BEFORE getaddrinfo so ungranted hosts leak zero DNS queries. */
    if (!rules_match_host(net->connect_rules, net->connect_count, norm, (uint16_t)port)) {
        return SLIME_IO_ERR_PERMISSION_DENIED;
    }
    char port_buf[6];
    unsigned pv = port;
    size_t plen = 0;
    char rev[6];
    while (pv > 0u) { rev[plen++] = (char)('0' + (pv % 10u)); pv /= 10u; }
    for (size_t i = 0; i < plen; i++) port_buf[i] = rev[plen - 1u - i];
    port_buf[plen] = '\0';

    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;
    struct addrinfo *res = NULL;
    if (getaddrinfo(norm, port_buf, &hints, &res) != 0 || !res) {
        if (res) freeaddrinfo(res);
        return SLIME_IO_ERR_NOT_FOUND;
    }
    size_t count = 0;
    for (const struct addrinfo *ai = res; ai; ai = ai->ai_next) count++;
    struct sockaddr_storage *list = (struct sockaddr_storage *)calloc(count, sizeof(*list));
    if (!list) {
        freeaddrinfo(res);
        return SLIME_IO_ERR_OTHER;
    }
    size_t idx = 0;
    int bad = 0;
    for (const struct addrinfo *ai = res; ai; ai = ai->ai_next) {
        size_t min_len = (ai->ai_family == AF_INET)
            ? sizeof(struct sockaddr_in)
            : (ai->ai_family == AF_INET6 ? sizeof(struct sockaddr_in6) : 0u);
        if (min_len == 0u || ai->ai_addrlen < min_len || ai->ai_addrlen > sizeof(*list)
            || is_forbidden_sockaddr(ai->ai_addr)) {
            bad = 1;
            break;
        }
        memcpy(&list[idx++], ai->ai_addr, ai->ai_addrlen);
    }
    freeaddrinfo(res);
    if (bad || idx == 0u) {
        free(list);
        return bad ? SLIME_IO_ERR_PERMISSION_DENIED : SLIME_IO_ERR_NOT_FOUND;
    }
    slime_io_err_t rc = slime_net_v1_tcp_connect_host_with_addrs(
        net, norm, strlen(norm), port, list, idx, deadline_ns, out_stream);
    free(list);
    return rc;
}

slime_io_err_t slime_net_v1_tcp_read(
    slime_net_v1_t *net,
    uint64_t stream,
    uint8_t *buf,
    size_t cap,
    uint64_t deadline_ns,
    size_t *out_read) {
    if (!net || !out_read || (cap > 0 && !buf)) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->streams || !slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&s->mu);
    int fd = (s->used && !s->exhausted && s->gen == slime_handle_gen(stream)) ? s->fd : -1;
    pthread_mutex_unlock(&s->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    for (;;) {
        ssize_t n = recv(fd, buf, cap, 0);
        if (n >= 0) { *out_read = (size_t)n; return SLIME_IO_OK; }
        int e = errno;
        if (e == EINTR) continue;
        if (e != EAGAIN && e != EWOULDBLOCK) return map_net_errno(e);
        if (deadline_ns == 0) return SLIME_IO_ERR_WOULD_BLOCK;
        int w = wait_fd(fd, POLLIN, deadline_ns, NULL);
        if (w == -2) return SLIME_IO_ERR_TIMED_OUT;
        if (w < 0) return map_net_errno(errno);
    }
}

slime_io_err_t slime_net_v1_tcp_write(
    slime_net_v1_t *net,
    uint64_t stream,
    const uint8_t *buf,
    size_t len,
    uint64_t deadline_ns,
    size_t *out_written) {
    if (!net || !out_written || (len > 0 && !buf)) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->streams || !slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&s->mu);
    int valid = (s->used && !s->exhausted && s->gen == slime_handle_gen(stream));
    int fd = valid ? s->fd : -1;
    int wclosed = valid ? s->write_closed : 0;
    pthread_mutex_unlock(&s->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    if (wclosed) return SLIME_IO_ERR_CLOSED;
    int flags = 0;
#ifdef MSG_NOSIGNAL
    flags = MSG_NOSIGNAL;
#endif
    for (;;) {
        ssize_t n = send(fd, buf, len, flags);
        if (n >= 0) {
            if ((size_t)n < len) {
                atomic_store_explicit(&s->want_write, 1, memory_order_release);
            } else if (atomic_load_explicit(&s->want_write, memory_order_relaxed) != 0) {
                atomic_store_explicit(&s->want_write, 0, memory_order_release);
            }
            *out_written = (size_t)n;
            return SLIME_IO_OK;
        }
        int e = errno;
        if (e == EINTR) continue;
        if (e != EAGAIN && e != EWOULDBLOCK) return map_net_errno(e);
        atomic_store_explicit(&s->want_write, 1, memory_order_release);
        if (deadline_ns == 0) return SLIME_IO_ERR_WOULD_BLOCK;
        int w = wait_fd(fd, POLLOUT, deadline_ns, NULL);
        if (w == -2) return SLIME_IO_ERR_TIMED_OUT;
        if (w < 0) return map_net_errno(errno);
    }
}

slime_io_err_t slime_net_v1_tcp_poll_ready(
    slime_net_v1_t *net,
    uint64_t stream,
    uint32_t interest,
    uint64_t deadline_ns,
    uint32_t *out_events) {
    if (!net || !out_events) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->streams || !slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&s->mu);
    int fd = (s->used && !s->exhausted && s->gen == slime_handle_gen(stream)) ? s->fd : -1;
    pthread_mutex_unlock(&s->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    short pe = 0;
    if (interest & (SLIME_READY_READ | SLIME_READY_HUP)) pe |= POLLIN;
    if (interest & SLIME_READY_WRITE) pe |= POLLOUT;
    short rev = 0;
    int w = wait_fd(fd, pe, deadline_ns, &rev);
    if (w == -2) return SLIME_IO_ERR_TIMED_OUT;
    if (w < 0) return map_net_errno(errno);
    uint32_t out = 0;
    if (rev & POLLIN) out |= SLIME_READY_READ;
    if (rev & POLLOUT) out |= SLIME_READY_WRITE;
    if (rev & POLLHUP) out |= SLIME_READY_HUP;
    if (rev & (POLLERR | POLLNVAL)) out |= SLIME_READY_ERROR;
    *out_events = out;
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_tcp_shutdown_write(slime_net_v1_t *net, uint64_t stream) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->streams || !slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&s->mu);
    if (!s->used || s->exhausted || s->gen != slime_handle_gen(stream)) {
        pthread_mutex_unlock(&s->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = s->fd;
    s->write_closed = 1;
    pthread_mutex_unlock(&s->mu);
    return (shutdown(fd, SHUT_WR) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

static slime_io_err_t close_stream_internal(slime_net_v1_t *net, uint64_t stream, int send_rst) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->streams || !slime_handle_valid(stream)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(stream);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *s = &net->streams[slot - 1u];
    pthread_mutex_lock(&net->mu);
    pthread_mutex_lock(&s->mu);
    if (!s->used || s->exhausted || s->gen != slime_handle_gen(stream)) {
        pthread_mutex_unlock(&s->mu);
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = s->fd;
    if (send_rst) {
        struct linger lin = { 1, 0 };
        (void)setsockopt(fd, SOL_SOCKET, SO_LINGER, &lin, (socklen_t)sizeof(lin));
    }
    if (s->watched_events != 0 && s->watched_fd == fd) {
        pthread_mutex_lock(&net->reactor_mu);
        reactor_detach_fd_locked(net, fd, s->watched_events);
        pthread_mutex_unlock(&net->reactor_mu);
    }
    s->watched_events = 0;
    s->watched_fd = -1;
    s->fd = -1;
    s->used = 0;
    atomic_store_explicit(&s->want_write, 0, memory_order_relaxed);
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    atomic_fetch_sub_explicit(&net->live_streams, 1, memory_order_release);
    pthread_mutex_unlock(&s->mu);
    pthread_mutex_unlock(&net->mu);
    return (close(fd) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

slime_io_err_t slime_net_v1_tcp_reset(slime_net_v1_t *net, uint64_t stream) {
    return close_stream_internal(net, stream, 1);
}

slime_io_err_t slime_net_v1_tcp_close(slime_net_v1_t *net, uint64_t stream) {
    return close_stream_internal(net, stream, 0);
}

slime_io_err_t slime_net_v1_listener_close(slime_net_v1_t *net, uint64_t listener) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    if (!net->listeners || !slime_handle_valid(listener)) return SLIME_IO_ERR_STALE_HANDLE;
    uint32_t slot = slime_handle_slot(listener);
    if (slot > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
    net_slot_t *l = &net->listeners[slot - 1u];
    pthread_mutex_lock(&net->mu);
    pthread_mutex_lock(&l->mu);
    if (!l->used || l->exhausted || l->gen != slime_handle_gen(listener)) {
        pthread_mutex_unlock(&l->mu);
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = l->fd;
    pthread_mutex_lock(&net->reactor_mu);
    if (net->reactor_listener_handle == listener) {
        reactor_detach_fd_locked(net, fd, SLIME_EV_READ);
        net->reactor_listener_handle = 0;
        net->reactor_listener_fd = -1;
    }
    pthread_mutex_unlock(&net->reactor_mu);
    l->fd = -1;
    l->used = 0;
    if (l->gen == UINT32_MAX) l->exhausted = 1;
    else l->gen++;
    atomic_fetch_sub_explicit(&net->live_listeners, 1, memory_order_release);
    pthread_mutex_unlock(&l->mu);
    pthread_mutex_unlock(&net->mu);
    return (close(fd) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

slime_io_err_t slime_net_v1_wait(
    slime_net_v1_t *net,
    uint64_t listener,
    const uint64_t *conns,
    size_t conn_count,
    const slime_wait_chan_t *chan,
    uint64_t deadline_ns,
    uint32_t *out_kind,
    uint64_t *out_stream,
    uint64_t *out_ready_indices,
    size_t ready_cap,
    size_t *out_ready_count,
    void *out_msg) {
    if (!net || !out_kind || (conn_count > 0 && !conns)) {
        return SLIME_IO_ERR_INVALID_INPUT;
    }
    if (out_ready_count) *out_ready_count = 0;
    if (out_stream) *out_stream = 0;
    *out_kind = SLIME_WAIT_TIME_UP;

    int lfd = -1;
    net_slot_t *lslot = NULL;
    if (listener != 0 && atomic_load_explicit(&net->live_streams, memory_order_relaxed) < net->max_conns) {
        if (!net->listeners || !slime_handle_valid(listener)) return SLIME_IO_ERR_STALE_HANDLE;
        uint32_t idx = slime_handle_slot(listener);
        if (idx > net->max_conns) return SLIME_IO_ERR_STALE_HANDLE;
        lslot = &net->listeners[idx - 1u];
        pthread_mutex_lock(&lslot->mu);
        lfd = (lslot->used && !lslot->exhausted && lslot->gen == slime_handle_gen(listener)) ? lslot->fd : -1;
        pthread_mutex_unlock(&lslot->mu);
        if (lfd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    }

    int chan_wfd = -1;
    int chan_active = 0;
    if (chan && chan->chan && chan->try_recv && chan->wake_fd && chan->wake_arm && chan->wake_disarm) {
        chan_wfd = chan->wake_fd(chan->chan);
        if (chan_wfd >= 0) {
            chan_active = 1;
            int crc = chan_recheck(chan, &chan_active, out_msg);
            if (crc == 1) {
                chan->wake_disarm(chan->chan);
                *out_kind = SLIME_WAIT_MESSAGE;
                return SLIME_IO_OK;
            }
            /* Closed channels stay inactive: keep waiting on sockets/listener. */
        }
    }

#if defined(SLIME_NET_KQUEUE) || defined(SLIME_NET_EPOLL)
    /* Only one thread may drive the persistent reactor at a time; concurrent
     * waiters fall through to the stateless poll(2) path below without touching
     * shared reactor_*, slot_*, cur_*, wait_prio, or s/l->watched_* fields. */
    if (atomic_exchange_explicit(&net->reactor_busy, 1u, memory_order_acq_rel) == 0u) {
    pthread_mutex_lock(&net->mu);
    pthread_mutex_lock(&net->reactor_mu);
    if (ensure_reactor_locked(net) != 0) {
        pthread_mutex_unlock(&net->reactor_mu);
        pthread_mutex_unlock(&net->mu);
        if (chan_active) chan->wake_disarm(chan->chan);
        atomic_store_explicit(&net->reactor_busy, 0u, memory_order_release);
        return SLIME_IO_ERR_IO;
    }
    int rfd = net->reactor_fd;

    int want_chan_fd = chan_active ? chan_wfd : -1;
    const void *want_chan_ptr = chan_active ? chan->chan : NULL;
    if (net->reactor_chan_fd != want_chan_fd || net->reactor_chan_ptr != want_chan_ptr) {
        if (net->reactor_chan_fd >= 0 && net->reactor_chan_fd != want_chan_fd) {
            reactor_detach_fd_locked(net, net->reactor_chan_fd, SLIME_EV_READ);
        }
        if (want_chan_fd >= 0) {
            reactor_watch_fd_locked(net, want_chan_fd, 0, SLIME_EV_READ, SLIME_NET_TAG_CHAN);
        }
        net->reactor_chan_fd = want_chan_fd;
        net->reactor_chan_ptr = want_chan_ptr;
    }

    if (lslot && (!lslot->used || lslot->exhausted || lslot->gen != slime_handle_gen(listener))) {
        pthread_mutex_unlock(&net->reactor_mu);
        pthread_mutex_unlock(&net->mu);
        if (chan_active) chan->wake_disarm(chan->chan);
        atomic_store_explicit(&net->reactor_busy, 0u, memory_order_release);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    uint64_t want_listener = lslot ? listener : 0;
    if (net->reactor_listener_handle != want_listener) {
        reactor_detach_fd_locked(net, net->reactor_listener_fd, SLIME_EV_READ);
        if (lslot) reactor_watch_fd_locked(net, lfd, 0, SLIME_EV_READ, SLIME_NET_TAG_LISTENER);
        net->reactor_listener_handle = want_listener;
        net->reactor_listener_fd = lfd;
    }

    uint64_t wait_gen = ++net->cur_wait_gen;
    if (wait_gen == 0) {
        memset(net->slot_wait_gen, 0, net->max_conns * sizeof(uint64_t));
        wait_gen = ++net->cur_wait_gen;
    }
    pthread_mutex_unlock(&net->reactor_mu);

    /* A stream slot's lifetime (used/fd/gen/watched) is stable while net->mu
     * is held; close/accept/connect all serialize on it. Stable idle streams
     * take only this one lock, no allocation, and no per-stream mutex. */
    for (size_t i = 0; i < conn_count; i++) {
        uint64_t h = conns[i];
        if (!slime_handle_valid(h)) continue;
        uint32_t slot = slime_handle_slot(h);
        if (slot > net->max_conns) continue;
        uint32_t idx = slot - 1u;
        net_slot_t *s = &net->streams[idx];
        if (s->used && !s->exhausted && s->gen == slime_handle_gen(h) && s->fd >= 0) {
            uint8_t want = SLIME_EV_READ
                | (atomic_load_explicit(&s->want_write, memory_order_relaxed) ? SLIME_EV_WRITE : 0);
            int fd = s->fd;
            if (s->watched_fd != fd || s->watched_events != want) {
                uint8_t prev = (s->watched_fd == fd) ? s->watched_events : 0;
                pthread_mutex_lock(&net->reactor_mu);
                reactor_watch_fd_locked(net, fd, prev, want, SLIME_NET_TAG_STREAM_BASE + (uint64_t)idx);
                pthread_mutex_unlock(&net->reactor_mu);
                s->watched_fd = fd;
                s->watched_events = want;
            }
            net->slot_to_vec[idx] = (uint32_t)i;
            net->slot_wait_gen[idx] = wait_gen;
        }
    }
    pthread_mutex_unlock(&net->mu);

    slime_io_err_t rc = SLIME_IO_OK;
    for (;;) {
        int timeout_ms = -1;
        uint64_t rem_ns = 0;
        if (deadline_ns == 0) {
            timeout_ms = 0;
        } else if (deadline_ns != UINT64_MAX) {
            uint64_t now = net_now_ns();
            if (now >= deadline_ns) {
                *out_kind = SLIME_WAIT_TIME_UP;
                break;
            }
            rem_ns = deadline_ns - now;
            uint64_t ms = (rem_ns + 999999ULL) / 1000000ULL;
            timeout_ms = (ms > (uint64_t)INT_MAX) ? INT_MAX : (int)ms;
        }

        int hooked = 0;
        if (deadline_ns != 0) {
            slime_net_wait_fn hook = atomic_load_explicit(&g_wait_hook, memory_order_acquire);
            if (hook) {
                short hrev = 0;
                int hrc = hook(rfd, POLLIN, deadline_ns, &hrev);
                if (hrc == 0) {
                    hooked = 1;
                } else if (hrc == -2) {
                    *out_kind = SLIME_WAIT_TIME_UP;
                    break;
                } else if (hrc < 0) {
                    rc = SLIME_IO_ERR_IO;
                    break;
                }
            }
        }

        int chan_fired = 0;
        int listen_fired = 0;
        size_t ready_n = 0;
        uint64_t seen_gen = ++net->cur_seen_gen;
        if (seen_gen == 0) {
            memset(net->slot_seen_gen, 0, net->max_conns * sizeof(uint64_t));
            seen_gen = ++net->cur_seen_gen;
        }

#if defined(SLIME_NET_KQUEUE)
        struct kevent evs[128];
        struct timespec ts = { 0, 0 };
        const struct timespec *tsp = NULL;
        if (deadline_ns == 0 || hooked) {
            tsp = &ts;
        } else if (deadline_ns != UINT64_MAX) {
            ts.tv_sec = (time_t)(rem_ns / 1000000000ULL);
            ts.tv_nsec = (long)(rem_ns % 1000000000ULL);
            tsp = &ts;
        }
        int n = kevent(rfd, NULL, 0, evs, 128, tsp);
        if (n < 0) {
            if (errno == EINTR) continue;
            rc = map_net_errno(errno);
            break;
        }
        for (int i = 0; i < n; i++) {
            uint64_t tag = (uint64_t)(uintptr_t)evs[i].udata;
            if (tag == SLIME_NET_TAG_CHAN) {
                chan_fired = 1;
            } else if (tag == SLIME_NET_TAG_LISTENER) {
                listen_fired = 1;
            } else if (tag >= SLIME_NET_TAG_STREAM_BASE) {
                uint64_t idx = tag - SLIME_NET_TAG_STREAM_BASE;
                if (idx >= net->max_conns) continue;
                if (net->slot_wait_gen[idx] != wait_gen) {
                    reactor_drop_stream(net, idx);
                } else if (net->slot_seen_gen[idx] != seen_gen) {
                    net->slot_seen_gen[idx] = seen_gen;
                    if (out_ready_indices && ready_n < ready_cap) {
                        out_ready_indices[ready_n++] = (uint64_t)net->slot_to_vec[idx];
                    }
                }
            }
        }
#else
        struct epoll_event evs[128];
        int wait_ms = hooked ? 0 : timeout_ms;
        int n = epoll_wait(rfd, evs, 128, wait_ms);
        if (n < 0) {
            if (errno == EINTR) continue;
            rc = map_net_errno(errno);
            break;
        }
        for (int i = 0; i < n; i++) {
            uint64_t tag = evs[i].data.u64;
            if (tag == SLIME_NET_TAG_CHAN) {
                chan_fired = 1;
            } else if (tag == SLIME_NET_TAG_LISTENER) {
                listen_fired = 1;
            } else if (tag >= SLIME_NET_TAG_STREAM_BASE) {
                uint64_t idx = tag - SLIME_NET_TAG_STREAM_BASE;
                if (idx >= net->max_conns) continue;
                if (net->slot_wait_gen[idx] != wait_gen) {
                    reactor_drop_stream(net, idx);
                } else if (net->slot_seen_gen[idx] != seen_gen) {
                    net->slot_seen_gen[idx] = seen_gen;
                    if (out_ready_indices && ready_n < ready_cap) {
                        out_ready_indices[ready_n++] = (uint64_t)net->slot_to_vec[idx];
                    }
                }
            }
        }
#endif
        (void)timeout_ms;
        if (n == 0) {
            if (hooked) continue;
            *out_kind = SLIME_WAIT_TIME_UP;
            break;
        }

        /* Rotate tie-break order across Message, Ready, and Visitor to prevent starvation. */
        uint8_t start_p = net->wait_prio;
        net->wait_prio = (uint8_t)((start_p + 1u) % 3u);
        int decided = 0;
        for (uint8_t step = 0; step < 3u && !decided; step++) {
            uint8_t p = (uint8_t)((start_p + step) % 3u);
            if (p == 0u && chan_fired && chan_active) {
                int crc = chan->try_recv(chan->chan, out_msg);
                if (crc == 1) {
                    *out_kind = SLIME_WAIT_MESSAGE;
                    decided = 1;
                } else if (crc == -1) {
                    chan->wake_disarm(chan->chan);
                    chan_active = 0;
                    reactor_disable_chan(net);
                } else {
                    /* Stale wake or another consumer won: re-arm before retrying. */
                    chan->wake_disarm(chan->chan);
                    crc = chan_recheck(chan, &chan_active, out_msg);
                    if (crc == 1) {
                        *out_kind = SLIME_WAIT_MESSAGE;
                        decided = 1;
                    } else if (crc == -1) {
                        reactor_disable_chan(net);
                    }
                }
            } else if (p == 1u && ready_n > 0) {
                *out_kind = SLIME_WAIT_READY;
                if (out_ready_count) *out_ready_count = ready_n;
                decided = 1;
            } else if (p == 2u && listen_fired && out_stream) {
                slime_sockaddr_t peer;
                memset(&peer, 0, sizeof(peer));
                slime_io_err_t arc = slime_net_v1_tcp_accept(net, listener, 0, out_stream, &peer);
                if (arc == SLIME_IO_OK) {
                    *out_kind = SLIME_WAIT_VISITOR;
                    decided = 1;
                } else if (arc != SLIME_IO_ERR_WOULD_BLOCK) {
                    rc = arc;
                    decided = 1;
                }
            }
        }
        if (decided) break;
    }
    if (chan_active) chan->wake_disarm(chan->chan);
    atomic_store_explicit(&net->reactor_busy, 0u, memory_order_release);
    return rc;
    }
#endif
    /* Portable poll(2) fallback (also used when another thread owns the shared reactor). */
    size_t extra = (lfd >= 0 ? 1u : 0u) + (chan_active ? 1u : 0u);
    size_t total = extra + conn_count;
    struct pollfd stack_pfds[64];
    uint64_t stack_tags[64];
    int stack_fds[64];
    short stack_events[64];
    short stack_revents[64];
    struct pollfd *pfds = (total <= 64u) ? stack_pfds : (struct pollfd *)malloc(total * sizeof(*pfds));
    uint64_t *tags = (total <= 64u) ? stack_tags : (uint64_t *)malloc(total * sizeof(*tags));
    int *map_fds = (total <= 64u) ? stack_fds : (int *)malloc(total * sizeof(*map_fds));
    short *map_events = (total <= 64u) ? stack_events : (short *)malloc(total * sizeof(*map_events));
    short *map_revents = (total <= 64u) ? stack_revents : (short *)malloc(total * sizeof(*map_revents));
    if (!pfds || !tags || !map_fds || !map_events || !map_revents) {
        if (pfds != stack_pfds) free(pfds);
        if (tags != stack_tags) free(tags);
        if (map_fds != stack_fds) free(map_fds);
        if (map_events != stack_events) free(map_events);
        if (map_revents != stack_revents) free(map_revents);
        if (chan_active) chan->wake_disarm(chan->chan);
        return SLIME_IO_ERR_OTHER;
    }
    slime_io_err_t rc = SLIME_IO_OK;
    for (;;) {
        size_t m = 0;
        if (chan_active) {
            pfds[m].fd = chan_wfd; pfds[m].events = POLLIN; pfds[m].revents = 0;
            map_fds[m] = chan_wfd; map_events[m] = POLLIN;
            tags[m++] = SLIME_NET_TAG_CHAN;
        }
        if (lfd >= 0) {
            pfds[m].fd = lfd; pfds[m].events = POLLIN; pfds[m].revents = 0;
            map_fds[m] = lfd; map_events[m] = POLLIN;
            tags[m++] = SLIME_NET_TAG_LISTENER;
        }
        for (size_t i = 0; i < conn_count; i++) {
            uint64_t h = conns[i];
            if (!slime_handle_valid(h)) continue;
            uint32_t slot = slime_handle_slot(h);
            if (slot > net->max_conns) continue;
            net_slot_t *s = &net->streams[slot - 1u];
            pthread_mutex_lock(&s->mu);
            if (s->used && !s->exhausted && s->gen == slime_handle_gen(h) && s->fd >= 0) {
                pfds[m].fd = s->fd;
                pfds[m].events = (short)(POLLIN | (atomic_load_explicit(&s->want_write, memory_order_relaxed) ? POLLOUT : 0));
                pfds[m].revents = 0;
                map_fds[m] = s->fd;
                map_events[m] = pfds[m].events;
                tags[m++] = SLIME_NET_TAG_STREAM_BASE + i;
            }
            pthread_mutex_unlock(&s->mu);
        }
        int timeout_ms = -1;
        if (deadline_ns == 0) {
            timeout_ms = 0;
        } else if (deadline_ns != UINT64_MAX) {
            uint64_t now = net_now_ns();
            if (now >= deadline_ns) { *out_kind = SLIME_WAIT_TIME_UP; break; }
            uint64_t ms = (deadline_ns - now + 999999ULL) / 1000000ULL;
            timeout_ms = (ms > (uint64_t)INT_MAX) ? INT_MAX : (int)ms;
        }
        int hooked = 0;
        if (deadline_ns != 0) {
            slime_net_wait_many_fn hook = atomic_load_explicit(&g_wait_many_hook, memory_order_acquire);
            if (hook) {
                int hrc = hook(map_fds, map_events, map_revents, m, deadline_ns);
                if (hrc == 0) {
                    hooked = 1;
                    size_t any = 0;
                    for (size_t i = 0; i < m; i++) {
                        pfds[i].revents = map_revents[i];
                        if (map_revents[i] != 0) any++;
                    }
                    if (any == 0) continue;
                } else if (hrc == -2) {
                    *out_kind = SLIME_WAIT_TIME_UP;
                    break;
                } else if (hrc < 0) {
                    rc = SLIME_IO_ERR_IO;
                    break;
                }
            }
        }
        if (!hooked) {
            int pr = poll(pfds, (nfds_t)m, timeout_ms);
            if (pr < 0) {
                if (errno == EINTR) continue;
                rc = map_net_errno(errno);
                break;
            }
            if (pr == 0) { *out_kind = SLIME_WAIT_TIME_UP; break; }
        }
        size_t ready_n = 0;
        int decided = 0;
        for (size_t i = 0; i < m; i++) {
            if (pfds[i].revents == 0) continue;
            if (tags[i] == SLIME_NET_TAG_CHAN && chan_active) {
                int crc = chan->try_recv(chan->chan, out_msg);
                if (crc == 1) { *out_kind = SLIME_WAIT_MESSAGE; decided = 1; break; }
                if (crc == -1) {
                    chan->wake_disarm(chan->chan);
                    chan_active = 0;
                } else {
                    chan->wake_disarm(chan->chan);
                    crc = chan_recheck(chan, &chan_active, out_msg);
                    if (crc == 1) { *out_kind = SLIME_WAIT_MESSAGE; decided = 1; break; }
                }
            } else if (tags[i] == SLIME_NET_TAG_LISTENER && out_stream) {
                slime_sockaddr_t peer;
                memset(&peer, 0, sizeof(peer));
                slime_io_err_t arc = slime_net_v1_tcp_accept(net, listener, 0, out_stream, &peer);
                if (arc == SLIME_IO_OK) { *out_kind = SLIME_WAIT_VISITOR; decided = 1; break; }
                if (arc != SLIME_IO_ERR_WOULD_BLOCK) { rc = arc; decided = 1; break; }
            } else if (tags[i] >= SLIME_NET_TAG_STREAM_BASE) {
                if (out_ready_indices && ready_n < ready_cap) {
                    out_ready_indices[ready_n++] = tags[i] - SLIME_NET_TAG_STREAM_BASE;
                }
            }
        }
        if (decided) break;
        if (ready_n > 0) {
            *out_kind = SLIME_WAIT_READY;
            if (out_ready_count) *out_ready_count = ready_n;
            break;
        }
    }
    if (pfds != stack_pfds) free(pfds);
    if (tags != stack_tags) free(tags);
    if (map_fds != stack_fds) free(map_fds);
    if (map_events != stack_events) free(map_events);
    if (map_revents != stack_revents) free(map_revents);
    if (chan_active) chan->wake_disarm(chan->chan);
    return rc;
}
