/*
 * Loopback HTTPS test server + strict client probe exercising runtime/slime-rt-tls
 * (OpenSSL TLS 1.2/1.3) for independent external client interop verification
 * (`openssl s_client`, `curl`, Python `ssl`, and `slime_tls_connect_fd`).
 *
 * Usage:
 *   tls_interop_server server <cert.pem> <key.pem> <port_file> <rotate_cert.pem> <rotate_key.pem>
 *     - Binds 127.0.0.1:0, writes port to <port_file>.
 *     - Serves generic HTTP/1.1 200 with JSON {"epoch":N,"serial":"..."}.
 *     - SIGUSR1 triggers atomic live cert rotation without closing listener.
 *     - SIGTERM exits cleanly.
 *   tls_interop_server client <ca.pem> <host> <port>
 *     - Connects via slime_tls_connect_fd with strict chain + hostname verification.
 *     - Prints serial/version on success (exit 0), or verify code on failure (exit 2).
 */
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#else
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_tls.h"

#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static volatile sig_atomic_t g_stop = 0;
static volatile sig_atomic_t g_rotate = 0;

static void on_term(int sig) { (void)sig; g_stop = 1; }
static void on_usr1(int sig) { (void)sig; g_rotate = 1; }

static int run_client(const char *ca_pem, const char *host, int port) {
    slime_tls_client_ctx_t *cli = NULL;
    int rc = slime_tls_client_ctx_create(ca_pem, false, 0x0303U, "http/1.1", &cli);
    if (rc != SLIME_TLS_OK) {
        fprintf(stderr, "client_ctx_create failed: %d\n", rc);
        return 1;
    }
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) {
        slime_tls_client_ctx_destroy(cli);
        return 1;
    }
    struct sockaddr_in sin;
    memset(&sin, 0, sizeof(sin));
    sin.sin_family = AF_INET;
    sin.sin_addr.s_addr = htonl(0x7f000001u);
    sin.sin_port = htons((uint16_t)port);
    if (connect(fd, (struct sockaddr *)&sin, sizeof(sin)) != 0) {
        close(fd);
        slime_tls_client_ctx_destroy(cli);
        return 1;
    }
    slime_tls_conn_t *conn = NULL;
    long vr = 0;
    rc = slime_tls_connect_fd(cli, fd, host, 3000, &conn, &vr);
    if (rc != SLIME_TLS_OK) {
        printf("VERIFY_FAIL rc=%d verify_code=%ld\n", rc, vr);
        close(fd);
        slime_tls_client_ctx_destroy(cli);
        return 2;
    }
    char serial[128] = {0};
    (void)slime_tls_conn_peer_cert_serial_hex(conn, serial, sizeof(serial));
    char req[256];
    int rlen = snprintf(req, sizeof(req), "GET / HTTP/1.1\r\nHost: %s\r\nConnection: close\r\n\r\n", host);
    size_t nw = 0, nr = 0;
    rc = slime_tls_conn_write(conn, (const uint8_t *)req, (size_t)rlen, &nw);
    uint8_t resp[512];
    memset(resp, 0, sizeof(resp));
    if (rc == SLIME_TLS_OK) {
        (void)slime_tls_conn_read(conn, resp, sizeof(resp) - 1, &nr);
    }
    printf("VERIFY_OK version=0x%04x serial=%s bytes=%zu\n", (unsigned)slime_tls_conn_version(conn), serial, nr);
    slime_tls_conn_shutdown(conn);
    slime_tls_conn_destroy(conn);
    close(fd);
    slime_tls_client_ctx_destroy(cli);
    return 0;
}

static int run_server(const char *cert_pem, const char *key_pem, const char *port_file, const char *rot_cert, const char *rot_key) {
    struct sigaction sa_t, sa_r;
    memset(&sa_t, 0, sizeof(sa_t));
    sa_t.sa_handler = on_term;
    sigaction(SIGTERM, &sa_t, NULL);
    sigaction(SIGINT, &sa_t, NULL);
    memset(&sa_r, 0, sizeof(sa_r));
    sa_r.sa_handler = on_usr1;
    sigaction(SIGUSR1, &sa_r, NULL);

    slime_tls_server_ctx_t *ctx = NULL;
    int rc = slime_tls_server_ctx_create(cert_pem, key_pem, 0x0303U, "http/1.1", &ctx);
    if (rc != SLIME_TLS_OK) {
        fprintf(stderr, "server_ctx_create failed: %d\n", rc);
        return 1;
    }

    int srv = socket(AF_INET, SOCK_STREAM, 0);
    if (srv < 0) {
        slime_tls_server_ctx_destroy(ctx);
        return 1;
    }
    int one = 1;
    setsockopt(srv, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
    struct sockaddr_in sin;
    memset(&sin, 0, sizeof(sin));
    sin.sin_family = AF_INET;
    sin.sin_addr.s_addr = htonl(0x7f000001u);
    sin.sin_port = 0;
    if (bind(srv, (struct sockaddr *)&sin, sizeof(sin)) != 0 || listen(srv, 16) != 0) {
        close(srv);
        slime_tls_server_ctx_destroy(ctx);
        return 1;
    }
    socklen_t slen = sizeof(sin);
    if (getsockname(srv, (struct sockaddr *)&sin, &slen) != 0) {
        close(srv);
        slime_tls_server_ctx_destroy(ctx);
        return 1;
    }
    FILE *pf = fopen(port_file, "wb");
    if (!pf) {
        close(srv);
        slime_tls_server_ctx_destroy(ctx);
        return 1;
    }
    fprintf(pf, "%u\n", (unsigned)ntohs(sin.sin_port));
    fclose(pf);

    while (!g_stop) {
        if (g_rotate) {
            g_rotate = 0;
            int rrc = slime_tls_server_ctx_rotate(ctx, rot_cert, rot_key);
            fprintf(stderr, "ROTATE rc=%d epoch=%llu\n", rrc, (unsigned long long)slime_tls_server_ctx_epoch(ctx));
            fflush(stderr);
        }
        int acc = accept(srv, NULL, NULL);
        if (acc < 0) {
            if (errno == EINTR) continue;
            break;
        }
        slime_tls_conn_t *conn = NULL;
        if (slime_tls_accept_fd(ctx, acc, 3000, &conn) == SLIME_TLS_OK) {
            uint8_t req[1024];
            size_t nr = 0, nw = 0;
            (void)slime_tls_conn_read(conn, req, sizeof(req), &nr);
            char body[128];
            int blen = snprintf(body, sizeof(body), "{\"ok\":true,\"epoch\":%llu}", (unsigned long long)slime_tls_server_ctx_epoch(ctx));
            char resp[384];
            int rlen = snprintf(
                resp, sizeof(resp),
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %d\r\nConnection: close\r\n\r\n%s",
                blen, body);
            (void)slime_tls_conn_write(conn, (const uint8_t *)resp, (size_t)rlen, &nw);
            slime_tls_conn_shutdown(conn);
            slime_tls_conn_destroy(conn);
        }
        close(acc);
    }

    close(srv);
    slime_tls_server_ctx_destroy(ctx);
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 5 && strcmp(argv[1], "client") == 0) {
        return run_client(argv[2], argv[3], atoi(argv[4]));
    }
    if (argc == 7 && strcmp(argv[1], "server") == 0) {
        return run_server(argv[2], argv[3], argv[4], argv[5], argv[6]);
    }
    fprintf(stderr, "invalid arguments\n");
    return 64;
}
