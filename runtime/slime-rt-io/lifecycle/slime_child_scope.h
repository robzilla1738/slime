/*
 * Scoped child processes that never outlive their scope, including on parent
 * SIGKILL (POSIX guardian + FD_CLOEXEC death pipe + process group kill;
 * Windows Job Object with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE).
 *
 * Pure C11, zero external dependencies.
 */
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct slime_child_scope slime_child_scope_t;

/* Result codes returned by slime_child_* functions. */
#define SLIME_CHILD_OK 0u
#define SLIME_CHILD_ERR_INVALID 9u
#define SLIME_CHILD_ERR_TIMED_OUT 11u
#define SLIME_CHILD_ERR_IO 8u
#define SLIME_CHILD_ERR_NOT_FOUND 1u
#define SLIME_CHILD_ERR_CLOSED 15u

/* Create a new child process scope. Returns SLIME_CHILD_OK on success. */
uint32_t slime_child_scope_create(slime_child_scope_t **out_scope);

/*
 * Spawn a child process bound to `scope`.
 * `argv` is a NULL-terminated array of UTF-8 strings (argv[0] is program path).
 * `envp` may be NULL to inherit the parent's environment.
 * On POSIX, `in_fd`/`out_fd`/`err_fd` may be -1 (inherit) or >= 0 (dup2'd in child).
 * Returns a 1-based child ID via `*out_child_id`.
 */
uint32_t slime_child_scope_spawn(
    slime_child_scope_t *scope,
    char *const argv[],
    char *const envp[],
    int in_fd,
    int out_fd,
    int err_fd,
    uint64_t *out_child_id);

/* Wait for a child up to `timeout_ms` (UINT64_MAX = wait until exit).
 * Sets `*out_exit_code` to exit status (or 128+sig on POSIX signal termination). */
uint32_t slime_child_scope_wait(
    slime_child_scope_t *scope,
    uint64_t child_id,
    uint64_t timeout_ms,
    int32_t *out_exit_code);

/* Terminate a single child (and its process group / subtree) within grace_ms. */
uint32_t slime_child_scope_kill(
    slime_child_scope_t *scope,
    uint64_t child_id,
    uint64_t grace_ms);

/* Initiate termination of all live children in parallel (grace_ms = 0 for immediate SIGKILL). */
void slime_child_scope_cancel_all(slime_child_scope_t *scope, uint64_t grace_ms);

/* Terminate all remaining children (graceful within grace_ms, then forced)
 * and destroy the scope. Safe to pass NULL. */
void slime_child_scope_destroy(slime_child_scope_t *scope, uint64_t grace_ms);

/* Return OS PID of the spawned grandchild/child (0 if invalid or reaped). */
uint64_t slime_child_scope_pid(slime_child_scope_t *scope, uint64_t child_id);

/* Return monotonic clock in milliseconds (0 if unsupported). */
uint64_t slime_child_scope_now_ms(void);

/* Create a cloexec pipe pair (optionally non-blocking on both ends). */
int slime_child_scope_make_pipe(int fds[2], int nonblock);

#ifdef __cplusplus
}
#endif
