/*
 * Minimal C11 closed-loop HTTP/1.1 load client for native recording benchmarks.
 * Eliminates Python GIL/socket jitter while emitting exact observed.jsonl and
 * metrics.json artifacts matching record_perf.py and record_perf_verify.py.
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#elif defined(__linux__)
#define _GNU_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include <arpa/inet.h>
#include <ctype.h>
#include <errno.h>
#include <inttypes.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

#define OPENING_STOCK 10
#define MAX_HDR_BYTES 65536
#define MAX_BODY_BYTES 65536
#define SPIN_TAIL_NS 150000ULL

static uint64_t mono_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0ULL;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

typedef struct {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    int target;
    int arrived;
    int gen;
    int aborted;
    void (*action)(void *);
    void *ctx;
} barrier_t;

static int barrier_init(barrier_t *b, int target, void (*action)(void *), void *ctx) {
    b->target = target;
    b->arrived = 0;
    b->gen = 0;
    b->aborted = 0;
    b->action = action;
    b->ctx = ctx;
    if (pthread_mutex_init(&b->mu, NULL) != 0) return -1;
    if (pthread_cond_init(&b->cv, NULL) != 0) {
        pthread_mutex_destroy(&b->mu);
        return -1;
    }
    return 0;
}

static void barrier_destroy(barrier_t *b) {
    pthread_cond_destroy(&b->cv);
    pthread_mutex_destroy(&b->mu);
}

static void barrier_abort(barrier_t *b) {
    pthread_mutex_lock(&b->mu);
    b->aborted = 1;
    pthread_cond_broadcast(&b->cv);
    pthread_mutex_unlock(&b->mu);
}

static int barrier_wait(barrier_t *b) {
    pthread_mutex_lock(&b->mu);
    if (b->aborted) {
        pthread_mutex_unlock(&b->mu);
        return -1;
    }
    int g = b->gen;
    if (++b->arrived == b->target) {
        if (b->action) b->action(b->ctx);
        b->arrived = 0;
        b->gen++;
        pthread_cond_broadcast(&b->cv);
        pthread_mutex_unlock(&b->mu);
        return 0;
    }
    while (b->gen == g && !b->aborted) {
        pthread_cond_wait(&b->cv, &b->mu);
    }
    int rc = b->aborted ? -1 : 0;
    pthread_mutex_unlock(&b->mu);
    return rc;
}

typedef struct {
    char *req;
    char *reply;
    int status;
} exchange_t;

typedef struct {
    int is_shop;
    int port;
    int clients;
    int warmup;
    int measured;
    int seeds;
    uint64_t delay_ns;
    exchange_t *exchanges;
    uint64_t *samples_ns;
    uint64_t *delays_ns;
    pthread_mutex_t mu;
    int next_job;
    int has_failure;
    int fail_slot;
    const char *fail_phase;
    int fail_index;
    const char *fail_op;
    const char *fail_err;
    int fail_errno;
    barrier_t gate;
    uint64_t stamps[2];
    int stamp_count;
} cfg_t;

static void record_stamp(void *ctx) {
    cfg_t *c = (cfg_t *)ctx;
    if (c->stamp_count < 2) c->stamps[c->stamp_count++] = mono_ns();
}

static void record_failure(
    cfg_t *c, int slot, const char *phase, int index, const char *op, const char *err, int en) {
    pthread_mutex_lock(&c->mu);
    if (!c->has_failure) {
        c->has_failure = 1;
        c->fail_slot = slot;
        c->fail_phase = phase;
        c->fail_index = index;
        c->fail_op = op;
        c->fail_err = err;
        c->fail_errno = en;
    }
    pthread_mutex_unlock(&c->mu);
    barrier_abort(&c->gate);
}

static int connect_loopback(int port, int timeout_sec, int slot, int index) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return -1;
#ifdef __linux__
    /* Spread short-lived client sockets across 127.0.0.2..201 so back-to-back
     * Shop cells never exhaust the 28k ephemeral port pool on 127.0.0.1
     * (slime_net_v1_tcp_accept does not restrict peer IP). */
    struct sockaddr_in src;
    memset(&src, 0, sizeof(src));
    src.sin_family = AF_INET;
    src.sin_port = 0;
    uint32_t seed = (uint32_t)getpid() * 31u + (uint32_t)port * 37u;
    uint32_t idx = (uint32_t)(slot >= 0 ? slot : 0) * 7u + (uint32_t)(index >= 0 ? index : 0);
    uint32_t octet = 2u + ((seed + idx) % 200u);
    src.sin_addr.s_addr = htonl(0x7f000000u | octet);
    if (bind(fd, (struct sockaddr *)&src, sizeof(src)) != 0) {
        int saved = errno;
        close(fd);
        errno = saved;
        return -1;
    }
#else
    (void)slot;
    (void)index;
#endif
    /* Allow Linux tcp_syn_retries backoff (1+2+4+8+16=31s) to complete before
     * SO_SNDTIMEO aborts connect() with EINPROGRESS (errno=115), then restore
     * the per-request send/recv timeout right after the handshake. Slow
     * connects remain honestly included in samples_ns. */
    struct timeval connect_tv = {.tv_sec = timeout_sec > 35 ? timeout_sec : 35, .tv_usec = 0};
    struct timeval tv = {.tv_sec = timeout_sec, .tv_usec = 0};
    if (setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &connect_tv, sizeof(connect_tv)) != 0 ||
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &connect_tv, sizeof(connect_tv)) != 0) {
        int saved = errno;
        close(fd);
        errno = saved;
        return -1;
    }
    int one = 1;
    (void)setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons((uint16_t)port);
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        int saved = errno;
        close(fd);
        errno = saved;
        return -1;
    }
    if (setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv)) != 0 ||
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv)) != 0) {
        int saved = errno;
        close(fd);
        errno = saved;
        return -1;
    }
    return fd;
}

static int send_all(int fd, const char *buf, size_t len, int *sent_any) {
    size_t sent = 0;
    *sent_any = 0;
    while (sent < len) {
        ssize_t n = send(fd, buf + sent, len - sent,
#ifdef MSG_NOSIGNAL
                         MSG_NOSIGNAL
#else
                         0
#endif
        );
        if (n < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (n == 0) {
            errno = EPIPE;
            return -1;
        }
        *sent_any = 1;
        sent += (size_t)n;
    }
    return 0;
}

static const char *find_hdr_end(const char *buf, size_t len) {
    if (len < 4) return NULL;
    const char *p = buf;
    const char *end = buf + len - 3;
    while (p < end) {
        const char *r = (const char *)memchr(p, '\r', (size_t)(end - p));
        if (!r) return NULL;
        if (r[1] == '\n' && r[2] == '\r' && r[3] == '\n') return r + 4;
        p = r + 1;
    }
    return NULL;
}

static int read_response(
    int fd, int *out_status, char *out_body, size_t body_cap, size_t *out_body_len,
    int *out_peer_close, int *out_eof_before_bytes) {
    char buf[MAX_HDR_BYTES + 1];
    size_t len = 0;
    const char *hend = NULL;
    *out_peer_close = 0;
    *out_eof_before_bytes = 0;
    while (!hend) {
        if (len >= MAX_HDR_BYTES) {
            errno = EMSGSIZE;
            return -1;
        }
        ssize_t n = recv(fd, buf + len, sizeof(buf) - 1 - len, 0);
        if (n < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (n == 0) {
            if (len == 0) *out_eof_before_bytes = 1;
            errno = ECONNRESET;
            return -1;
        }
        len += (size_t)n;
        buf[len] = '\0';
        hend = find_hdr_end(buf, len);
    }
    size_t hlen = (size_t)(hend - buf);
    const char *sp = memchr(buf, ' ', hlen);
    if (!sp || (size_t)(hend - sp) < 5 || !isdigit((unsigned char)sp[1]) ||
        !isdigit((unsigned char)sp[2]) || !isdigit((unsigned char)sp[3])) {
        errno = EPROTO;
        return -1;
    }
    *out_status = 100 * (sp[1] - '0') + 10 * (sp[2] - '0') + (sp[3] - '0');

    long content_len = -1;
    const char *line = memchr(buf, '\n', hlen);
    if (line) line++;
    while (line && line < hend) {
        const char *nl = memchr(line, '\n', (size_t)(hend - line));
        size_t llen = nl ? (size_t)(nl - line) : (size_t)(hend - line);
        if (llen > 0 && line[llen - 1] == '\r') llen--;
        if (llen == 0) break;
        if (llen >= 15 && strncasecmp(line, "Content-Length:", 15) == 0) {
            const char *v = line + 15;
            while ((size_t)(v - line) < llen && (*v == ' ' || *v == '\t')) v++;
            char tmp[32];
            size_t tl = llen - (size_t)(v - line);
            if (tl >= sizeof(tmp)) {
                errno = EPROTO;
                return -1;
            }
            memcpy(tmp, v, tl);
            tmp[tl] = '\0';
            char *endp = NULL;
            long val = strtol(tmp, &endp, 10);
            if (!isdigit((unsigned char)tmp[0]) || !endp || endp == tmp || val < 0 || (size_t)val >= body_cap) {
                errno = EPROTO;
                return -1;
            }
            while (*endp == ' ' || *endp == '\t') endp++;
            if (*endp != '\0') {
                errno = EPROTO;
                return -1;
            }
            content_len = val;
        } else if (llen >= 11 && strncasecmp(line, "Connection:", 11) == 0) {
            const char *v = line + 11;
            while ((size_t)(v - line) < llen && (*v == ' ' || *v == '\t')) v++;
            if (llen - (size_t)(v - line) >= 5 && strncasecmp(v, "close", 5) == 0) {
                *out_peer_close = 1;
            }
        }
        line = nl ? (nl + 1) : hend;
    }

    size_t have = len - hlen;
    if (content_len < 0) {
        if (have >= body_cap) {
            errno = EMSGSIZE;
            return -1;
        }
        memcpy(out_body, hend, have);
        while (1) {
            if (have + 1 >= body_cap) {
                errno = EMSGSIZE;
                return -1;
            }
            ssize_t n = recv(fd, out_body + have, body_cap - 1 - have, 0);
            if (n < 0) {
                if (errno == EINTR) continue;
                return -1;
            }
            if (n == 0) break;
            have += (size_t)n;
        }
        out_body[have] = '\0';
        *out_body_len = have;
        *out_peer_close = 1;
        return 0;
    }
    size_t need = (size_t)content_len;
    if (have >= need) {
        memcpy(out_body, hend, need);
        out_body[need] = '\0';
        *out_body_len = need;
        return 0;
    }
    memcpy(out_body, hend, have);
    while (have < need) {
        ssize_t n = recv(fd, out_body + have, need - have, 0);
        if (n < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (n == 0) {
            errno = ECONNRESET;
            return -1;
        }
        have += (size_t)n;
    }
    out_body[need] = '\0';
    *out_body_len = need;
    return 0;
}

static void precise_delay(uint64_t delay_ns, int clients) {
    uint64_t target = mono_ns() + delay_ns;
    if (clients > 1) {
        /* Avoid multi-thread busy-spinning starving low-vCPU hosts on c=16/32. */
#if defined(__linux__)
        struct timespec ts = {
            .tv_sec = (time_t)(target / 1000000000ULL),
            .tv_nsec = (long)(target % 1000000000ULL),
        };
        while (clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &ts, NULL) == EINTR) {
        }
#else
        struct timespec req = {
            .tv_sec = (time_t)(delay_ns / 1000000000ULL),
            .tv_nsec = (long)(delay_ns % 1000000000ULL),
        };
        struct timespec rem;
        while (nanosleep(&req, &rem) == -1 && errno == EINTR) {
            req = rem;
        }
#endif
        return;
    }
    if (delay_ns > SPIN_TAIL_NS + 50000ULL) {
        uint64_t sleep_ns = delay_ns - SPIN_TAIL_NS;
        struct timespec ts = {
            .tv_sec = (time_t)(sleep_ns / 1000000000ULL),
            .tv_nsec = (long)(sleep_ns % 1000000000ULL),
        };
        nanosleep(&ts, NULL);
    }
    while (mono_ns() < target) {
        /* Precise sub-millisecond tail for single-client 20% delay controls. */
    }
}

static int do_shop_request(cfg_t *c, int index, int arrival, int slot, const char *phase) {
    int id = (index % OPENING_STOCK) + 1;
    char body[128];
    int blen = snprintf(body, sizeof(body), "{\"id\":%d,\"sku\":101,\"qty\":1}", id);
    char req[384];
    int rlen = snprintf(
        req, sizeof(req),
        "POST /checkout HTTP/1.1\r\n"
        "Host: 127.0.0.1\r\n"
        "Content-Type: application/json\r\n"
        "Content-Length: %d\r\n"
        "Connection: close\r\n\r\n%s",
        blen, body);
    int fd = connect_loopback(c->port, 6, slot, index);
    if (fd < 0) {
        record_failure(c, slot, phase, index, "connect", "OSError", errno);
        return -1;
    }
    int sent_any = 0;
    if (send_all(fd, req, (size_t)rlen, &sent_any) != 0) {
        int en = errno;
        close(fd);
        record_failure(c, slot, phase, index, "send", "OSError", en);
        return -1;
    }
    char rbuf[MAX_BODY_BYTES];
    size_t rbody_len = 0;
    int status = 0, peer_close = 0, eof_early = 0;
    if (read_response(fd, &status, rbuf, sizeof(rbuf), &rbody_len, &peer_close, &eof_early) != 0) {
        int en = errno;
        close(fd);
        record_failure(c, slot, phase, index, "read", "OSError", en);
        return -1;
    }
    /* Drain Shop's FIN (server calls shutdown_write before close) so the
     * peer closes first instead of racing client close() into RST or
     * client-side TIME_WAIT. */
    char drain[64];
    while (1) {
        ssize_t dn = recv(fd, drain, sizeof(drain), 0);
        if (dn > 0) continue;
        if (dn < 0 && errno == EINTR) continue;
        break;
    }
    close(fd);

    int expected_stock = OPENING_STOCK - id;
    int expected_ledger = id * 1500;
    char expected[256];
    int elen = snprintf(
        expected, sizeof(expected),
        "{\"order\":{\"id\":%d,\"sku\":101,\"qty\":1},\"amount\":1500,"
        "\"balance\":{\"stock\":%d,\"reserved\":0,\"ledger\":%d}}",
        id, expected_stock, expected_ledger);
    if (status != 201 || (int)rbody_len != elen || memcmp(rbuf, expected, (size_t)elen) != 0) {
        record_failure(c, slot, phase, index, "receipt", "ValueError", 0);
        return -1;
    }
    c->exchanges[arrival].req = strdup(body);
    c->exchanges[arrival].reply = strdup(rbuf);
    c->exchanges[arrival].status = status;
    if (!c->exchanges[arrival].req || !c->exchanges[arrival].reply) {
        record_failure(c, slot, phase, index, "submit", "MemoryError", ENOMEM);
        return -1;
    }
    return 0;
}

static int do_w5_request(
    cfg_t *c, int *fd_io, int index, int slot, const char *phase) {
    int key = index + 1;
    char body[128];
    int blen = snprintf(body, sizeof(body), "{\"req_id\":\"%d\",\"csv\":\"%d,1\"}", key, key);
    char req[384];
    int rlen = snprintf(
        req, sizeof(req),
        "POST /import HTTP/1.1\r\n"
        "Host: 127.0.0.1:%d\r\n"
        "Content-Type: application/json\r\n"
        "Content-Length: %d\r\n"
        "Connection: keep-alive\r\n\r\n%s",
        c->port, blen, body);

    char rbuf[MAX_BODY_BYTES];
    size_t rbody_len = 0;
    int status = 0, peer_close = 0, eof_early = 0;

    for (int attempt = 0; attempt < 2; attempt++) {
        int reused = (*fd_io >= 0);
        if (!reused) {
            *fd_io = connect_loopback(c->port, 5, slot, index);
            if (*fd_io < 0) {
                record_failure(c, slot, phase, index, "connect", "OSError", errno);
                return -1;
            }
        }
        int sent_any = 0;
        if (send_all(*fd_io, req, (size_t)rlen, &sent_any) != 0) {
            int en = errno;
            close(*fd_io);
            *fd_io = -1;
            if (reused && attempt == 0 && !sent_any && (en == EPIPE || en == ECONNRESET)) continue;
            record_failure(c, slot, phase, index, "request", "OSError", en);
            return -1;
        }
        if (read_response(*fd_io, &status, rbuf, sizeof(rbuf), &rbody_len, &peer_close, &eof_early) != 0) {
            int en = errno;
            close(*fd_io);
            *fd_io = -1;
            /* Match http.client: reconnect once only if a reused socket hit clean EOF before any byte. */
            if (reused && attempt == 0 && eof_early) continue;
            record_failure(c, slot, phase, index, "read", "OSError", en);
            return -1;
        }
        if (peer_close) {
            close(*fd_io);
            *fd_io = -1;
        }
        break;
    }

    if (status != 200) {
        record_failure(c, slot, phase, index, "status", "ValueError", 0);
        return -1;
    }
    c->exchanges[index].req = strdup(body);
    c->exchanges[index].reply = strdup(rbuf);
    c->exchanges[index].status = status;
    if (!c->exchanges[index].req || !c->exchanges[index].reply) {
        record_failure(c, slot, phase, index, "submit", "MemoryError", ENOMEM);
        return -1;
    }
    return 0;
}

typedef struct {
    cfg_t *cfg;
    int slot;
} worker_arg_t;

static void *worker_main(void *arg) {
    worker_arg_t *wa = (worker_arg_t *)arg;
    cfg_t *c = wa->cfg;
    int slot = wa->slot;
    int fd = -1;
    for (int i = slot; i < c->warmup; i += c->clients) {
        int rc = c->is_shop
            ? do_shop_request(c, i, c->seeds + i, slot, "warmup")
            : do_w5_request(c, &fd, i, slot, "warmup");
        if (rc != 0) goto out;
    }
    if (barrier_wait(&c->gate) != 0) goto out;
    while (1) {
        pthread_mutex_lock(&c->mu);
        if (c->has_failure || c->next_job >= c->measured) {
            pthread_mutex_unlock(&c->mu);
            break;
        }
        int idx = c->next_job++;
        pthread_mutex_unlock(&c->mu);
        uint64_t start = mono_ns();
        int rc = c->is_shop
            ? do_shop_request(c, c->warmup + idx, c->seeds + c->warmup + idx, slot, "measured")
            : do_w5_request(c, &fd, c->warmup + idx, slot, "measured");
        if (rc != 0) goto out;
        uint64_t end;
        if (c->delay_ns > 0) {
            uint64_t before = mono_ns();
            precise_delay(c->delay_ns, c->clients);
            end = mono_ns();
            c->delays_ns[idx] = end - before;
        } else {
            end = mono_ns();
        }
        c->samples_ns[idx] = end - start;
    }
    (void)barrier_wait(&c->gate);
out:
    if (fd >= 0) close(fd);
    return NULL;
}

static int cmp_u64(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a;
    uint64_t y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

static void write_json_str(FILE *fp, const char *s) {
    fputc('"', fp);
    for (const unsigned char *p = (const unsigned char *)s; *p; p++) {
        if (*p == '"' || *p == '\\') {
            fputc('\\', fp);
            fputc(*p, fp);
        } else if (*p < 0x20) {
            fprintf(fp, "\\u%04x", *p);
        } else {
            fputc(*p, fp);
        }
    }
    fputc('"', fp);
}

static int parse_u64_arg(const char *s, uint64_t *out) {
    char *end = NULL;
    errno = 0;
    unsigned long long v = strtoull(s, &end, 10);
    if (errno != 0 || !end || end == s || *end != '\0') return -1;
    *out = (uint64_t)v;
    return 0;
}

int main(int argc, char **argv) {
    cfg_t c;
    memset(&c, 0, sizeof(c));
    const char *service = NULL;
    const char *observed_path = NULL;
    const char *metrics_path = NULL;
    uint64_t tmp = 0;
    for (int i = 1; i < argc; i++) {
        if (i + 1 >= argc) {
            fprintf(stderr, "missing value for %s\n", argv[i]);
            return 2;
        }
        const char *flag = argv[i++];
        const char *val = argv[i];
        if (strcmp(flag, "--service") == 0) service = val;
        else if (strcmp(flag, "--observed") == 0) observed_path = val;
        else if (strcmp(flag, "--metrics") == 0) metrics_path = val;
        else if (strcmp(flag, "--port") == 0 && parse_u64_arg(val, &tmp) == 0 && tmp <= 65535) c.port = (int)tmp;
        else if (strcmp(flag, "--clients") == 0 && parse_u64_arg(val, &tmp) == 0 && tmp >= 1 && tmp <= 256) c.clients = (int)tmp;
        else if (strcmp(flag, "--warmup") == 0 && parse_u64_arg(val, &tmp) == 0) c.warmup = (int)tmp;
        else if (strcmp(flag, "--measured") == 0 && parse_u64_arg(val, &tmp) == 0 && tmp >= 1) c.measured = (int)tmp;
        else if (strcmp(flag, "--delay-ns") == 0 && parse_u64_arg(val, &tmp) == 0) c.delay_ns = tmp;
        else {
            fprintf(stderr, "invalid argument %s=%s\n", flag, val);
            return 2;
        }
    }
    if (!service || !observed_path || !metrics_path || c.port <= 0 || c.clients <= 0 || c.measured <= 0) {
        fputs("missing required arguments\n", stderr);
        return 2;
    }
    if (strcmp(service, "shop") == 0) c.is_shop = 1;
    else if (strcmp(service, "w5") == 0) c.is_shop = 0;
    else {
        fputs("unknown service\n", stderr);
        return 2;
    }

    c.seeds = c.is_shop ? OPENING_STOCK : 0;
    int total_exchanges = c.seeds + c.warmup + c.measured;
    c.exchanges = (exchange_t *)calloc((size_t)total_exchanges, sizeof(exchange_t));
    c.samples_ns = (uint64_t *)calloc((size_t)c.measured, sizeof(uint64_t));
    if (c.delay_ns > 0) c.delays_ns = (uint64_t *)calloc((size_t)c.measured, sizeof(uint64_t));
    if (!c.exchanges || !c.samples_ns || (c.delay_ns > 0 && !c.delays_ns)) {
        fputs("out of memory\n", stderr);
        return 2;
    }
    pthread_mutex_init(&c.mu, NULL);
    if (barrier_init(&c.gate, c.clients, record_stamp, &c) != 0) {
        fputs("barrier init failed\n", stderr);
        return 2;
    }

    if (c.is_shop) {
        for (int i = 0; i < OPENING_STOCK; i++) {
            if (do_shop_request(&c, i, i, -1, "seed") != 0) break;
        }
    }
    if (!c.has_failure) {
        pthread_t *threads = (pthread_t *)calloc((size_t)c.clients, sizeof(pthread_t));
        worker_arg_t *args = (worker_arg_t *)calloc((size_t)c.clients, sizeof(worker_arg_t));
        if (!threads || !args) {
            fputs("out of memory\n", stderr);
            return 2;
        }
        for (int i = 0; i < c.clients; i++) {
            args[i] = (worker_arg_t){.cfg = &c, .slot = i};
            if (pthread_create(&threads[i], NULL, worker_main, &args[i]) != 0) {
                record_failure(&c, i, "warmup", -1, "worker", "OSError", errno);
                for (int j = 0; j < i; j++) pthread_join(threads[j], NULL);
                free(threads);
                free(args);
                goto fail;
            }
        }
        for (int i = 0; i < c.clients; i++) pthread_join(threads[i], NULL);
        free(threads);
        free(args);
    }

fail:
    barrier_destroy(&c.gate);
    pthread_mutex_destroy(&c.mu);
    if (c.has_failure) {
        char errno_buf[16];
        if (c.fail_errno) snprintf(errno_buf, sizeof(errno_buf), "%d", c.fail_errno);
        else strcpy(errno_buf, "None");
        if (c.fail_slot < 0) {
            fprintf(stderr, "slot=None phase=%s index=%d operation=%s error=%s errno=%s\n",
                    c.fail_phase, c.fail_index, c.fail_op, c.fail_err, errno_buf);
        } else {
            fprintf(stderr, "slot=%d phase=%s index=%d operation=%s error=%s errno=%s\n",
                    c.fail_slot, c.fail_phase, c.fail_index, c.fail_op, c.fail_err, errno_buf);
        }
        return 3;
    }

    FILE *obs = fopen(observed_path, "wx");
    if (!obs) {
        perror("open observed");
        return 2;
    }
    for (int i = 0; i < total_exchanges; i++) {
        fputc('[', obs);
        write_json_str(obs, c.exchanges[i].req);
        fprintf(obs, ", %d, ", c.exchanges[i].status);
        write_json_str(obs, c.exchanges[i].reply);
        fputs("]\n", obs);
    }
    if (fclose(obs) != 0) {
        perror("close observed");
        return 2;
    }

    uint64_t *sorted = (uint64_t *)malloc((size_t)c.measured * sizeof(uint64_t));
    if (!sorted) return 2;
    memcpy(sorted, c.samples_ns, (size_t)c.measured * sizeof(uint64_t));
    qsort(sorted, (size_t)c.measured, sizeof(uint64_t), cmp_u64);
    size_t p99_idx = ((size_t)99 * (size_t)c.measured + 99u) / 100u - 1u;
    uint64_t p99_ns = sorted[p99_idx];
    free(sorted);
    uint64_t duration = c.stamps[1] - c.stamps[0];
    if (duration == 0) {
        fputs("zero elapsed duration\n", stderr);
        return 2;
    }
    double rps = ((double)c.measured * 1e9) / (double)duration;

    FILE *met = fopen(metrics_path, "wx");
    if (!met) {
        perror("open metrics");
        return 2;
    }
    fprintf(met, "{\"elapsed_ns\":%" PRIu64 ",\"rps\":%.17g,\"p99_ns\":%" PRIu64 ",\"samples_ns\":[",
            duration, rps, p99_ns);
    for (int i = 0; i < c.measured; i++) {
        if (i) fputc(',', met);
        fprintf(met, "%" PRIu64, c.samples_ns[i]);
    }
    fputc(']', met);
    if (c.delay_ns > 0) {
        fputs(",\"delays_ns\":[", met);
        for (int i = 0; i < c.measured; i++) {
            if (i) fputc(',', met);
            fprintf(met, "%" PRIu64, c.delays_ns[i]);
        }
        fputc(']', met);
    }
    fputs("}\n", met);
    if (fclose(met) != 0) {
        perror("close metrics");
        return 2;
    }

    for (int i = 0; i < total_exchanges; i++) {
        free(c.exchanges[i].req);
        free(c.exchanges[i].reply);
    }
    free(c.exchanges);
    free(c.samples_ns);
    free(c.delays_ns);
    return 0;
}
