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

