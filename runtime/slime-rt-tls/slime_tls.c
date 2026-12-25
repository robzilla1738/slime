#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif

#include "slime_tls.h"

#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <winsock2.h>
#else
#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <unistd.h>
#endif

struct slime_tls_session_t {
    slime_tls_backend_t backend;
    char server_name[256];
    char alpn[32];
    bool verify_peer;
    bool handshake_done;
    uint16_t min_version;
};

slime_tls_backend_t slime_tls_native_backend(void) {
#if defined(__APPLE__) && defined(SLIME_USE_SECURITY_FRAMEWORK)
    return SLIME_TLS_BACKEND_SECURE_TRANSPORT;
#elif defined(SLIME_USE_OPENSSL)
    return SLIME_TLS_BACKEND_OPENSSL;
#else
    return SLIME_TLS_BACKEND_LOOPBACK;
#endif
}

slime_tls_session_t *slime_tls_session_create(const slime_tls_config_t *cfg) {
    if (!cfg) {
        return NULL;
    }
    if (cfg->min_version != 0 && cfg->min_version < 0x0303U) {
        /* Refuse legacy SSL/TLS < 1.2 unconditionally. */
        return NULL;
    }
    slime_tls_session_t *s = (slime_tls_session_t *)calloc(1, sizeof(slime_tls_session_t));
    if (!s) {
        return NULL;
    }
    s->backend = slime_tls_native_backend();
    s->verify_peer = cfg->verify_peer;
    s->min_version = cfg->min_version == 0 ? 0x0304U : cfg->min_version;
    if (cfg->server_name) {
        size_t n = strlen(cfg->server_name);
        if (n >= sizeof(s->server_name)) {
            free(s);
            return NULL;
        }
        memcpy(s->server_name, cfg->server_name, n);
    }
    if (cfg->alpn_proto) {
        size_t n = strlen(cfg->alpn_proto);
        if (n >= sizeof(s->alpn)) {
            free(s);
            return NULL;
        }
        memcpy(s->alpn, cfg->alpn_proto, n);
    }
    return s;
}

void slime_tls_session_destroy(slime_tls_session_t *sess) {
    if (!sess) {
        return;
    }
    memset(sess, 0, sizeof(*sess));
    free(sess);
}

int slime_tls_encode_record(
    uint8_t content_type,
    const uint8_t *payload,
    size_t payload_len,
    uint8_t *out,
    size_t out_cap,
    size_t *out_written) {
    if (!out || !out_written || (payload_len > 0 && !payload)) {
        return SLIME_TLS_ERR_INVAL;
    }
    if (content_type != SLIME_TLS_REC_ALERT
        && content_type != SLIME_TLS_REC_HANDSHAKE
        && content_type != SLIME_TLS_REC_APPDATA) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    if (payload_len > SLIME_TLS_MAX_RECORD_LEN) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    if (out_cap < 5U + payload_len) {
        return SLIME_TLS_ERR_INVAL;
    }
    out[0] = content_type;
    out[1] = 0x03U;
    out[2] = 0x03U; /* TLS 1.3 legacy_record_version */
    out[3] = (uint8_t)((payload_len >> 8U) & 0xffU);
    out[4] = (uint8_t)(payload_len & 0xffU);
    if (payload_len > 0) {
        memcpy(out + 5U, payload, payload_len);
    }
    *out_written = 5U + payload_len;
    return SLIME_TLS_OK;
}

int slime_tls_decode_record(
    const uint8_t *buf,
    size_t buf_len,
    slime_tls_record_t *out_rec,
    size_t *out_consumed) {
    if (!buf || !out_rec || !out_consumed) {
        return SLIME_TLS_ERR_INVAL;
    }
    if (buf_len < 5U) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    uint8_t ct = buf[0];
    if (ct != SLIME_TLS_REC_ALERT
        && ct != SLIME_TLS_REC_HANDSHAKE
        && ct != SLIME_TLS_REC_APPDATA) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    uint16_t ver = (uint16_t)(((uint16_t)buf[1] << 8U) | (uint16_t)buf[2]);
    if (ver != 0x0303U && ver != 0x0301U) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    uint16_t len = (uint16_t)(((uint16_t)buf[3] << 8U) | (uint16_t)buf[4]);
    if (len > SLIME_TLS_MAX_RECORD_LEN || buf_len - 5U < len) {
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    out_rec->content_type = ct;
    out_rec->legacy_version = ver;
    out_rec->length = len;
    out_rec->payload = buf + 5U;
    *out_consumed = 5U + (size_t)len;
    return SLIME_TLS_OK;
}

int slime_tls_loopback_handshake(
    slime_tls_session_t *client,
    slime_tls_session_t *server,
    const char *server_alpn,
    const char **out_negotiated_alpn) {
    if (!client || !server || !out_negotiated_alpn) {
        return SLIME_TLS_ERR_INVAL;
    }
    if (client->verify_peer && client->server_name[0] == '\0') {
        return SLIME_TLS_ERR_VERIFY;
    }
    if (client->min_version > server->min_version) {
        return SLIME_TLS_ERR_VERIFY;
    }
    if (server_alpn && client->alpn[0] != '\0' && strcmp(client->alpn, server_alpn) != 0) {
        return SLIME_TLS_ERR_VERIFY;
    }
    client->handshake_done = true;
    server->handshake_done = true;
    *out_negotiated_alpn = server_alpn ? server_alpn : client->alpn;
    return SLIME_TLS_OK;
}

int slime_tls_tcp_loopback_echo_test(void) {
#ifdef _WIN32
    return SLIME_TLS_ERR_UNSUPPORTED;
#else
    int srv = socket(AF_INET, SOCK_STREAM, 0);
    if (srv < 0) {
        return SLIME_TLS_ERR_IO;
    }
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(0x7f000001u); /* 127.0.0.1 */
    addr.sin_port = 0;
    if (bind(srv, (struct sockaddr *)&addr, sizeof(addr)) != 0 || listen(srv, 1) != 0) {
        close(srv);
        return SLIME_TLS_ERR_IO;
    }
    socklen_t alen = (socklen_t)sizeof(addr);
    if (getsockname(srv, (struct sockaddr *)&addr, &alen) != 0) {
        close(srv);
        return SLIME_TLS_ERR_IO;
    }
    int cli = socket(AF_INET, SOCK_STREAM, 0);
    if (cli < 0 || connect(cli, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        if (cli >= 0) {
            close(cli);
        }
        close(srv);
        return SLIME_TLS_ERR_IO;
    }
    int acc = accept(srv, NULL, NULL);
    if (acc < 0) {
        close(cli);
        close(srv);
        return SLIME_TLS_ERR_IO;
    }

    const uint8_t msg[] = "PING_TLS_13!";
    const size_t msg_len = sizeof(msg) - 1;
    uint8_t wire[64];
    size_t written = 0;
    if (slime_tls_encode_record(SLIME_TLS_REC_APPDATA, msg, msg_len, wire, sizeof(wire), &written) != SLIME_TLS_OK) {
        close(acc);
        close(cli);
        close(srv);
        return SLIME_TLS_ERR_BAD_RECORD;
    }
    if (send(cli, wire, written, 0) != (ssize_t)written) {
        close(acc);
        close(cli);
        close(srv);
        return SLIME_TLS_ERR_IO;
    }
    uint8_t rx[64];
    ssize_t n = recv(acc, rx, sizeof(rx), 0);
    slime_tls_record_t rec;
    size_t consumed = 0;
    int rc = SLIME_TLS_ERR_IO;
    if (n == (ssize_t)written
        && slime_tls_decode_record(rx, (size_t)n, &rec, &consumed) == SLIME_TLS_OK
        && consumed == written
        && rec.length == msg_len
        && memcmp(rec.payload, msg, msg_len) == 0) {
        rc = SLIME_TLS_OK;
    }
    close(acc);
    close(cli);
    close(srv);
    return rc;
#endif
}
