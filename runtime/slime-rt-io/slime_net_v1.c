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

typedef struct {
    int used;
    int exhausted;
    uint32_t gen;
    int fd;
    int write_closed;
} net_slot_t;

struct slime_net_v1 {
    pthread_mutex_t mu;
    net_rule_t *listen_rules;
    size_t listen_count;
    net_rule_t *connect_rules;
    size_t connect_count;
    size_t max_conns;
    size_t live_listeners;
    size_t live_streams;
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

static net_slot_t *lookup_net(net_slot_t *arr, size_t cap, uint64_t handle) {
    if (!arr || !slime_handle_valid(handle)) return NULL;
    uint32_t slot = slime_handle_slot(handle);
    if (slot > cap) return NULL;
    net_slot_t *s = &arr[slot - 1u];
    if (!s->used || s->exhausted || s->gen != slime_handle_gen(handle)) return NULL;
    return s;
}

static const net_slot_t *lookup_net_const(const net_slot_t *arr, size_t cap, uint64_t handle) {
    if (!arr || !slime_handle_valid(handle)) return NULL;
    uint32_t slot = slime_handle_slot(handle);
    if (slot > cap) return NULL;
    const net_slot_t *s = &arr[slot - 1u];
    if (!s->used || s->exhausted || s->gen != slime_handle_gen(handle)) return NULL;
    return s;
}

static int alloc_net_slot(net_slot_t *arr, size_t cap, int fd, uint64_t *out_handle) {
    for (size_t i = 0; i < cap; i++) {
        if (!arr[i].used && !arr[i].exhausted) {
            if (arr[i].gen == 0) arr[i].gen = 1;
            arr[i].used = 1;
            arr[i].fd = fd;
            arr[i].write_closed = 0;
            *out_handle = slime_handle_pack((uint32_t)(i + 1), arr[i].gen);
            return 1;
        }
    }
    return 0;
}

static _Atomic(slime_net_wait_fn) g_wait_hook = NULL;

void slime_net_v1_set_wait_hook(slime_net_wait_fn hook) {
    atomic_store_explicit(&g_wait_hook, hook, memory_order_release);
}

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
    if (pthread_mutex_init(&n->mu, NULL) != 0) { free(n); return SLIME_IO_ERR_OTHER; }
    *out_net = n;
    return SLIME_IO_OK;
}

static slime_io_err_t alloc_net_tables(slime_net_v1_t *n, size_t max_connections) {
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
    if (net->listeners) {
        for (size_t i = 0; i < net->max_conns; i++) {
            if (net->listeners[i].used && net->listeners[i].fd >= 0) close(net->listeners[i].fd);
        }
        free(net->listeners);
    }
    if (net->streams) {
        for (size_t i = 0; i < net->max_conns; i++) {
            if (net->streams[i].used && net->streams[i].fd >= 0) close(net->streams[i].fd);
        }
        free(net->streams);
    }
    free_rules(net->listen_rules, net->listen_count);
    free_rules(net->connect_rules, net->connect_count);
    pthread_mutex_destroy(&net->mu);
    free(net);
}

size_t slime_net_v1_live_listeners(const slime_net_v1_t *net) {
    if (!net) return 0;
    pthread_mutex_lock(&((slime_net_v1_t *)net)->mu);
    size_t n = net->live_listeners;
    pthread_mutex_unlock(&((slime_net_v1_t *)net)->mu);
    return n;
}

size_t slime_net_v1_live_streams(const slime_net_v1_t *net) {
    if (!net) return 0;
    pthread_mutex_lock(&((slime_net_v1_t *)net)->mu);
    size_t n = net->live_streams;
    pthread_mutex_unlock(&((slime_net_v1_t *)net)->mu);
    return n;
}

/* C-internal FD lookup used solely by slime_cap_tls.c (never exposed to Slime source). */
int slime_net_v1_internal_stream_fd(slime_net_v1_t *net, uint64_t stream) {
    if (!net) return -1;
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    int fd = s ? s->fd : -1;
    pthread_mutex_unlock(&net->mu);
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
    pthread_mutex_lock(&net->mu);
    int full = (net->live_listeners >= net->max_conns);
    pthread_mutex_unlock(&net->mu);
    if (full) return SLIME_IO_ERR_LIMIT_EXCEEDED;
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
    if (net->live_listeners >= net->max_conns || !alloc_net_slot(net->listeners, net->max_conns, fd, out_listener)) {
        pthread_mutex_unlock(&net->mu);
        close(fd);
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    net->live_listeners++;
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
    pthread_mutex_lock(&((slime_net_v1_t *)net)->mu);
    const net_slot_t *l = lookup_net_const(net->listeners, net->max_conns, listener);
    int fd = l ? l->fd : -1;
    pthread_mutex_unlock(&((slime_net_v1_t *)net)->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    struct sockaddr_storage ss;
    socklen_t slen = sizeof(ss);
    if (getsockname(fd, (struct sockaddr *)&ss, &slen) != 0) return map_net_errno(errno);
    *out_addr = from_ss(&ss);
    return SLIME_IO_OK;
}

slime_io_err_t slime_net_v1_tcp_accept(
    slime_net_v1_t *net,
    uint64_t listener,
    uint64_t deadline_ns,
    uint64_t *out_stream,
    slime_sockaddr_t *out_peer) {
    if (!net || !out_stream) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *l = lookup_net(net->listeners, net->max_conns, listener);
    int lfd = l ? l->fd : -1;
    int full = (net->live_streams >= net->max_conns);
    pthread_mutex_unlock(&net->mu);
    if (lfd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    if (full) return SLIME_IO_ERR_LIMIT_EXCEEDED;
    unsigned retries = 0;
    for (;;) {
        struct sockaddr_storage ss;
        socklen_t slen = sizeof(ss);
        int fd = accept(lfd, (struct sockaddr *)&ss, &slen);
        if (fd >= 0) {
            int yes = 1;
            disable_sigpipe(fd);
            (void)setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, (socklen_t)sizeof(yes));
            if (set_nonblock(fd) != 0) { int e = errno; close(fd); return map_net_errno(e); }
            pthread_mutex_lock(&net->mu);
            if (net->live_streams >= net->max_conns || !alloc_net_slot(net->streams, net->max_conns, fd, out_stream)) {
                pthread_mutex_unlock(&net->mu);
                close(fd);
                return SLIME_IO_ERR_LIMIT_EXCEEDED;
            }
            net->live_streams++;
            pthread_mutex_unlock(&net->mu);
            if (out_peer) *out_peer = from_ss(&ss);
            return SLIME_IO_OK;
        }
        int e = errno;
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
    pthread_mutex_lock(&net->mu);
    int full = (net->live_streams >= net->max_conns);
    pthread_mutex_unlock(&net->mu);
    if (full) return SLIME_IO_ERR_LIMIT_EXCEEDED;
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
    if (net->live_streams >= net->max_conns || !alloc_net_slot(net->streams, net->max_conns, fd, out_stream)) {
        pthread_mutex_unlock(&net->mu);
        close(fd);
        return SLIME_IO_ERR_LIMIT_EXCEEDED;
    }
    net->live_streams++;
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
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    int fd = s ? s->fd : -1;
    pthread_mutex_unlock(&net->mu);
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
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    int fd = s ? s->fd : -1;
    int wclosed = s ? s->write_closed : 0;
    pthread_mutex_unlock(&net->mu);
    if (fd < 0) return SLIME_IO_ERR_STALE_HANDLE;
    if (wclosed) return SLIME_IO_ERR_CLOSED;
    int flags = 0;
#ifdef MSG_NOSIGNAL
    flags = MSG_NOSIGNAL;
#endif
    for (;;) {
        ssize_t n = send(fd, buf, len, flags);
        if (n >= 0) { *out_written = (size_t)n; return SLIME_IO_OK; }
        int e = errno;
        if (e == EINTR) continue;
        if (e != EAGAIN && e != EWOULDBLOCK) return map_net_errno(e);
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
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    int fd = s ? s->fd : -1;
    pthread_mutex_unlock(&net->mu);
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
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    if (!s) {
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = s->fd;
    s->write_closed = 1;
    pthread_mutex_unlock(&net->mu);
    return (shutdown(fd, SHUT_WR) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

slime_io_err_t slime_net_v1_tcp_reset(slime_net_v1_t *net, uint64_t stream) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    if (!s) {
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    struct linger lin;
    lin.l_onoff = 1;
    lin.l_linger = 0;
    (void)setsockopt(s->fd, SOL_SOCKET, SO_LINGER, &lin, (socklen_t)sizeof(lin));
    int fd = s->fd;
    s->fd = -1;
    s->used = 0;
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    net->live_streams--;
    pthread_mutex_unlock(&net->mu);
    return (close(fd) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

slime_io_err_t slime_net_v1_tcp_close(slime_net_v1_t *net, uint64_t stream) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *s = lookup_net(net->streams, net->max_conns, stream);
    if (!s) {
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = s->fd;
    s->fd = -1;
    s->used = 0;
    if (s->gen == UINT32_MAX) s->exhausted = 1;
    else s->gen++;
    net->live_streams--;
    pthread_mutex_unlock(&net->mu);
    return (close(fd) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}

slime_io_err_t slime_net_v1_listener_close(slime_net_v1_t *net, uint64_t listener) {
    if (!net) return SLIME_IO_ERR_INVALID_INPUT;
    pthread_mutex_lock(&net->mu);
    net_slot_t *l = lookup_net(net->listeners, net->max_conns, listener);
    if (!l) {
        pthread_mutex_unlock(&net->mu);
        return SLIME_IO_ERR_STALE_HANDLE;
    }
    int fd = l->fd;
    l->fd = -1;
    l->used = 0;
    if (l->gen == UINT32_MAX) l->exhausted = 1;
    else l->gen++;
    net->live_listeners--;
    pthread_mutex_unlock(&net->mu);
    return (close(fd) == 0) ? SLIME_IO_OK : map_net_errno(errno);
}
