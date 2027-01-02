// Verify configurable HTTP/3 per-stream deadline ABI checks fail closed.
// Link against libslime_net_h3_ffi.a (built with --features secure-h3).
#include <assert.h>
#include <stdint.h>
#include <stddef.h>

extern uint32_t slime_cap_net_h3_open_deadline(
    uint64_t connection,
    const uint8_t *method,
    uint64_t method_len,
    const uint8_t *path,
    uint64_t path_len,
    const uint8_t *fields,
    uint64_t fields_len,
    uint64_t timeout_ms,
    uint64_t *out);
extern uint32_t slime_cap_net_h3_receive_deadline(
    uint64_t connection,
    uint64_t timeout_ms,
    uint64_t *out);
extern uint32_t slime_cap_net_h3_accept(uint64_t listener, uint64_t *out);

int main(void) {
    enum { invalid_input = 9, stale_handle = 16 };
    const uint64_t retired = UINT64_MAX;
    const uint8_t method[] = "GET";
    const uint8_t path[] = "/";
    uint64_t handle = UINT64_MAX;

    // Control: existing accept rejects retired handles with StaleHandle.
    assert(slime_cap_net_h3_accept(retired, &handle) == stale_handle);
    assert(handle == 0);

    // Invalid deadlines (0 ms and overflow) MUST fail closed with InvalidInput.
    handle = UINT64_MAX;
    assert(slime_cap_net_h3_open_deadline(
               retired, method, 3, path, 1, NULL, 0, 0, &handle) == invalid_input);
    assert(handle == 0);

    handle = UINT64_MAX;
    assert(slime_cap_net_h3_open_deadline(
               retired, method, 3, path, 1, NULL, 0, UINT64_MAX, &handle) == invalid_input);
    assert(handle == 0);

    handle = UINT64_MAX;
    assert(slime_cap_net_h3_receive_deadline(retired, 0, &handle) == invalid_input);
    assert(handle == 0);

    handle = UINT64_MAX;
    assert(slime_cap_net_h3_receive_deadline(retired, UINT64_MAX, &handle) == invalid_input);
    assert(handle == 0);

    // Valid deadlines reach handle lookup and return permits cleanly across > MAX_HANDLES calls.
    for (unsigned i = 0; i < 1200; ++i) {
        handle = UINT64_MAX;
        assert(slime_cap_net_h3_open_deadline(
                   retired, method, 3, path, 1, NULL, 0, 500, &handle) == stale_handle);
        assert(handle == 0);
        handle = UINT64_MAX;
        assert(slime_cap_net_h3_receive_deadline(retired, 500, &handle) == stale_handle);
        assert(handle == 0);
    }
    return 0;
}
