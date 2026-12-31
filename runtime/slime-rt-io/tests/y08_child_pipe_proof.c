/* C01/Y08 witness test for scoped piped child execution and child_scope helpers. */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if !defined(_WIN32)
#include <unistd.h>
#endif

#include "slime_child_scope.h"

uint32_t slime_cap_process_child_scope_open(uint64_t *out_h);
uint32_t slime_cap_process_child_scope_close(uint64_t scope_h, uint64_t grace_ms);
uint32_t slime_cap_process_child_run_piped(
    uint64_t scope_h, const uint8_t *cmd, uint64_t cmd_len,
    const uint8_t *args_nul, uint64_t args_len,
    const uint8_t *stdin_ptr, uint64_t stdin_len,
    uint64_t timeout_ms, uint64_t max_bytes, uint64_t *out_pipe_h);
int32_t slime_cap_process_child_pipe_exit_code(uint64_t h);
void slime_cap_process_child_pipe_stdout(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len);
void slime_cap_process_child_pipe_stderr(uint64_t h, const uint8_t **out_ptr, uint64_t *out_len);
uint32_t slime_cap_process_child_pipe_free(uint64_t h);
void slime_cap_process_free_buf(uint8_t *buf);

int main(void) {
    uint64_t t0 = slime_child_scope_now_ms();
    assert(t0 > 0u);

#if !defined(_WIN32)
    int fds[2] = { -1, -1 };
    assert(slime_child_scope_make_pipe(fds, 1) == 0);
    assert(fds[0] >= 0 && fds[1] >= 0);
    assert(close(fds[0]) == 0 && close(fds[1]) == 0);

    uint64_t scope_h = 0u;
    assert(slime_cap_process_child_scope_open(&scope_h) == SLIME_CHILD_OK);
    assert(scope_h != 0u);

    const char *cmd = "/bin/cat";
    const uint8_t input[] = "y08-pipe-ok";
    uint64_t pipe_h = 0u;
    assert(slime_cap_process_child_run_piped(
        scope_h, (const uint8_t *)cmd, (uint64_t)strlen(cmd),
        NULL, 0u, input, (uint64_t)(sizeof(input) - 1u),
        5000u, 65536u, &pipe_h) == SLIME_CHILD_OK);
    assert(pipe_h != 0u);
    assert(slime_cap_process_child_pipe_exit_code(pipe_h) == 0);

    const uint8_t *out = NULL, *err = NULL;
    uint64_t out_len = 0u, err_len = 0u;
    slime_cap_process_child_pipe_stdout(pipe_h, &out, &out_len);
    slime_cap_process_child_pipe_stderr(pipe_h, &err, &err_len);
    assert(out != NULL && out_len == sizeof(input) - 1u);
    assert(memcmp(out, input, (size_t)out_len) == 0);
    assert(err == NULL && err_len == 0u);
    slime_cap_process_free_buf((uint8_t *)out);
    slime_cap_process_free_buf((uint8_t *)err);

    assert(slime_cap_process_child_pipe_free(pipe_h) == SLIME_CHILD_OK);
    assert(slime_cap_process_child_pipe_free(pipe_h) == SLIME_CHILD_ERR_NOT_FOUND);
    assert(slime_cap_process_child_pipe_exit_code(pipe_h) == -1);
    assert(slime_cap_process_child_scope_close(scope_h, 50u) == SLIME_CHILD_OK);
#endif
    puts("y08_child_pipe_proof: PASS");
    return 0;
}
