// Link against the secure-h3 static archive. No sockets or credentials required.
#include <assert.h>
#include <stddef.h>
#include <stdint.h>

extern uint32_t slime_cap_net_h3_accept(uint64_t, uint64_t *);
extern uint32_t slime_cap_net_h3_receive(uint64_t, uint64_t *);
extern uint32_t slime_cap_net_h3_address(uint64_t, uint8_t **, uint64_t *);
extern uint32_t slime_cap_net_h3_head(uint64_t, uint8_t **, uint64_t *);
extern uint32_t slime_cap_net_h3_read(uint64_t, uint8_t **, uint64_t *);
extern uint32_t slime_cap_net_h3_trailers(uint64_t, uint8_t **, uint64_t *);
extern uint32_t slime_cap_net_h3_open(uint64_t, const uint8_t *, uint64_t,
                                     const uint8_t *, uint64_t, const uint8_t *,
                                     uint64_t, uint64_t *);
extern uint32_t slime_cap_net_h3_respond(uint64_t, uint32_t, const uint8_t *, uint64_t);
extern void slime_cap_net_h3_free(uint8_t *);

int main(void) {
    enum { invalid_input = 9, stale_handle = 16 };
    const uint64_t retired = UINT64_MAX;
    uint32_t (*const outputs[])(uint64_t, uint8_t **, uint64_t *) = {
        slime_cap_net_h3_address, slime_cap_net_h3_head,
        slime_cap_net_h3_read, slime_cap_net_h3_trailers,
    };
    for (size_t i = 0; i < sizeof outputs / sizeof outputs[0]; ++i) {
        uint8_t sentinel = 42;
        uint8_t *bytes = &sentinel;
        uint64_t length = UINT64_MAX;
        assert(outputs[i](retired, &bytes, &length) == stale_handle);
        assert(bytes == NULL && length == 0 && sentinel == 42);
        slime_cap_net_h3_free(bytes);
    }

    // Failed receives and opens must return their reservations to the pool.
    const uint8_t method[] = "GET", path[] = "/";
    for (unsigned i = 0; i < 2048; ++i) {
        uint64_t handle = UINT64_MAX;
        assert(slime_cap_net_h3_receive(retired, &handle) == stale_handle);
        assert(handle == 0);
        handle = UINT64_MAX;
        assert(slime_cap_net_h3_accept(retired, &handle) == stale_handle);
        assert(handle == 0);
        handle = UINT64_MAX;
        assert(slime_cap_net_h3_open(retired, method, 3, path, 1, NULL, 0, &handle)
               == stale_handle);
        assert(handle == 0);
    }
    // A wide status must be rejected before a truncating u16 conversion.
    assert(slime_cap_net_h3_respond(retired, 65536u + 200u, NULL, 0) == invalid_input);
    assert(slime_cap_net_h3_respond(retired, 200u, NULL, 0) == stale_handle);
    return 0;
}
