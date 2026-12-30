/*
 * Slime out-of-process C library sandbox (`slime_sandbox.h`).
 *
 * Runs risky or untrusted C library calls in an isolated child process over an
 * AF_UNIX SOCK_STREAM socketpair with POSIX resource limits (`RLIMIT_AS`,
 * `RLIMIT_CPU`, `RLIMIT_NOFILE`, `RLIMIT_CORE=0`), inherited-FD closing,
 * bounded frame lengths, timeout enforcement, cancellation support, and
 * process-group crash containment.
 *
 * Security boundary note: provides process isolation, FD hygiene, rlimits,
 * and timeout/crash containment only. It does not apply OS filesystem or
 * network confinement (seccomp / sandbox-exec / Landlock).
 */

#ifndef SLIME_SANDBOX_H
#define SLIME_SANDBOX_H

#include "slime_abi_v1.h"

#ifdef __cplusplus
extern "C" {
#endif

#define SLIME_SANDBOX_MAX_FRAME_BYTES (16u * 1024u * 1024u)
#define SLIME_SANDBOX_OP_SHUTDOWN     0xffffffffu

typedef struct SlimeSandboxLimits {
    uint64_t max_memory_bytes; /* 0 = inherit */
    uint32_t max_cpu_secs;     /* 0 = inherit */
    uint32_t max_open_files;   /* 0 = inherit */
    uint32_t call_timeout_ms;  /* 0 = 5000 ms default */
    uint32_t max_frame_bytes;  /* 0 = SLIME_SANDBOX_MAX_FRAME_BYTES */
} SlimeSandboxLimits;

/* Handler invoked inside the isolated sandbox child process.
 * Return SLIME_ABI_OK on success or a SlimeAbiStatus error code.
 * Write response bytes into `resp_buf` (capacity `resp_cap`) and set `*out_resp_len`. */
typedef int32_t (*SlimeSandboxHandlerFn)(
    void *ctx,
    uint32_t op,
    const uint8_t *req_ptr,
    size_t req_len,
    uint8_t *resp_buf,
    size_t resp_cap,
    size_t *out_resp_len);

typedef struct SlimeSandbox {
    int fd;
    int child_pid;
    uint32_t next_seq;
    uint32_t call_timeout_ms;
    uint32_t max_frame_bytes;
    uint32_t closed;
    uint32_t child_crashed;
} SlimeSandbox;

int32_t slime_sandbox_spawn(
    SlimeSandbox *sb,
    const SlimeSandboxLimits *limits,
    SlimeSandboxHandlerFn handler,
    void *handler_ctx,
    SlimeAbiError *out_err);

int32_t slime_sandbox_call(
    SlimeSandbox *sb,
    uint32_t op,
    const uint8_t *req_ptr,
    size_t req_len,
    uint8_t *resp_buf,
    size_t resp_cap,
    size_t *out_resp_len,
    const SlimeCancelToken *cancel,
    SlimeAbiError *out_err);

int32_t slime_sandbox_destroy(
    SlimeSandbox *sb,
    SlimeAbiError *out_err);

#ifdef __cplusplus
}
#endif

#endif /* SLIME_SANDBOX_H */
