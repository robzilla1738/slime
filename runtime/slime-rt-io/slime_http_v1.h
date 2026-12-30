/*
 * Generic versioned C ABI header for the pure-safe-Rust `slime-net` HTTP/1.1 &
 * RFC 6455 WebSocket engine (linked from `libslime_net_ffi.a` / `.dylib`).
 *
 * Guarantees:
 * - Zero application-specific routing or Shop/Order policy.
 * - Explicit caller-owned buffer lifetimes (parsed spans index caller's `in_buf`).
 * - Zero unwinding/panics across C ABI (`no_std`, `panic = "abort"`, checked lengths/arithmetic, fallible allocations).
 * - Separate library so programs not using HTTP/WS do NOT link `slime-net`.
 */
#pragma once
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SLIME_HTTP_V1_ABI_VERSION 1u

#define SLIME_HTTP_V1_OK               0
#define SLIME_HTTP_V1_ERR_INCOMPLETE  -1
#define SLIME_HTTP_V1_ERR_MALFORMED   -2
#define SLIME_HTTP_V1_ERR_HEADER_LIMIT -3
#define SLIME_HTTP_V1_ERR_BODY_LIMIT  -4
#define SLIME_HTTP_V1_ERR_DEADLINE    -5
#define SLIME_HTTP_V1_ERR_BUFFER_SMALL -6
#define SLIME_HTTP_V1_ERR_INVALID_ARG -7
#define SLIME_HTTP_V1_ERR_STALE_HANDLE -8
#define SLIME_HTTP_V1_ERR_PROTOCOL    -9
#define SLIME_HTTP_V1_ERR_INVALID_UTF8 -10
#define SLIME_HTTP_V1_ERR_LIMIT        -11
#define SLIME_HTTP_V1_ERR_PANIC       -255

#define SLIME_HTTP_FLAG_KEEP_ALIVE      (1u << 0)
#define SLIME_HTTP_FLAG_EXPECT_CONTINUE (1u << 1)
#define SLIME_HTTP_FLAG_CHUNKED         (1u << 2)

typedef struct {
    size_t offset;
    size_t len;
} slime_span_v1_t;

typedef struct {
    slime_span_v1_t name;
    slime_span_v1_t value;
} slime_http_header_span_v1_t;

typedef struct {
    size_t max_headers;
    size_t max_header_bytes;
    size_t max_body_bytes;
    uint64_t deadline_ns;
} slime_http_config_v1_t;

typedef struct {
    slime_span_v1_t method;
    slime_span_v1_t target;
    slime_span_v1_t version;
    size_t header_count;
    size_t body_len;
    size_t consumed;
    uint32_t flags;
} slime_http_req_meta_v1_t;

typedef struct {
    const uint8_t *name_ptr;
    size_t name_len;
    const uint8_t *val_ptr;
    size_t val_len;
} slime_http_header_kv_t;

typedef struct {
    uint8_t fin;
    uint8_t opcode;
    uint16_t close_code;
    size_t payload_len;
    size_t consumed;
} slime_ws_frame_meta_v1_t;

uint32_t slime_http_v1_abi_version(void);
slime_http_config_v1_t slime_http_v1_config_default(void);

int32_t slime_http_v1_parse_request(
    const slime_http_config_v1_t *cfg,
    const uint8_t *in_buf,
    size_t in_len,
    uint64_t elapsed_ns,
    slime_http_req_meta_v1_t *out_meta,
    slime_http_header_span_v1_t *out_headers,
    size_t max_headers_out,
    uint8_t *out_body,
    size_t body_cap);

int32_t slime_http_v1_encode_response(
    uint16_t status,
    const uint8_t *reason_ptr,
    size_t reason_len,
    const slime_http_header_kv_t *headers_ptr,
    size_t header_count,
    const uint8_t *body_ptr,
    size_t body_len,
    uint32_t flags,
    uint8_t *out_buf,
    size_t out_cap,
    size_t *out_written);

int32_t slime_http_v1_parse_response(
    const slime_http_config_v1_t *cfg,
    const uint8_t *in_buf,
    size_t in_len,
    uint16_t *out_status,
    uint32_t *out_flags,
    size_t *out_consumed,
    slime_http_header_span_v1_t *out_headers,
    size_t max_headers_out,
    size_t *out_header_count,
    uint8_t *out_body,
    size_t body_cap,
    size_t *out_body_len);

int32_t slime_http_v1_parse_response_eof(
    const slime_http_config_v1_t *cfg,
    const uint8_t *in_buf,
    size_t in_len,
    uint16_t *out_status,
    uint32_t *out_flags,
    size_t *out_consumed,
    slime_http_header_span_v1_t *out_headers,
    size_t max_headers_out,
    size_t *out_header_count,
    uint8_t *out_body,
    size_t body_cap,
    size_t *out_body_len);

int32_t slime_ws_v1_accept_key(
    const uint8_t *key_ptr,
    size_t key_len,
    uint8_t *out_buf,
    size_t out_cap,
    size_t *out_written);

int32_t slime_ws_v1_server_upgrade(
    const uint8_t *req_ptr,
    size_t req_len,
    size_t max_header_bytes,
    uint8_t *out_resp,
    size_t out_cap,
    size_t *out_written,
    size_t *out_consumed);

int32_t slime_ws_v1_verify_client_upgrade(
    const uint8_t *resp_ptr,
    size_t resp_len,
    const uint8_t *key_ptr,
    size_t key_len,
    size_t max_header_bytes,
    size_t *out_consumed);

int32_t slime_ws_v1_encode_frame(
    uint8_t fin,
    uint8_t opcode,
    const uint8_t *payload_ptr,
    size_t payload_len,
    uint8_t has_mask,
    const uint8_t *mask_key,
    uint8_t *out_buf,
    size_t out_cap,
    size_t *out_written);

int32_t slime_ws_v1_decode_frame(
    const uint8_t *in_buf,
    size_t in_len,
    uint8_t is_server,
    size_t max_msg_bytes,
    slime_ws_frame_meta_v1_t *out_meta,
    uint8_t *out_payload,
    size_t payload_cap);

int32_t slime_ws_v1_session_open(size_t max_msg_bytes, size_t max_queued_bytes, uint64_t *out_handle);
int32_t slime_ws_v1_session_close_frame(uint64_t handle, uint16_t code, uint8_t *out_buf, size_t out_cap, size_t *out_written);
int32_t slime_ws_v1_session_destroy(uint64_t handle);

#ifdef __cplusplus
}
#endif
