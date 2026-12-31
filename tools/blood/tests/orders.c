/* A request must release its ticket even if cancelled or invalid. The
   generated headers are compiled together to check the real module boundary. */
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include "orders.h"
#include "blood_orders.h"

#define CHECK(x) do { if (!(x)) { fprintf(stderr, "line %d: %s\n", __LINE__, #x); return 1; } } while (0)
#define CHECK_FIELD(f) _Static_assert(offsetof(BatchReport, f) == offsetof(bridge_orders_BatchReport, f), #f)
_Static_assert(sizeof(BatchReport) == sizeof(bridge_orders_BatchReport), "result size");
_Static_assert(_Alignof(BatchReport) == _Alignof(bridge_orders_BatchReport), "result alignment");
CHECK_FIELD(written);
CHECK_FIELD(released);
CHECK_FIELD(status);

static int replay(size_t n, size_t capacity, uint32_t cancel, uint32_t invalid) {
    uint32_t orders[65], a[65], b[65];
    for (unsigned i = 0; i < 65; ++i) {
        orders[i] = i == invalid ? 0 : (i * 29 + 7) % 83 + 1;
        a[i] = b[i] = UINT32_MAX;
    }
    bridge_orders_BatchReport old = blood_quote(orders, n, a, capacity, cancel);
    CHECK(blood_last_trap_code() == 0);
    BatchReport port = quote_batch((SlimeSlice_U32){ orders, n },
                                   (SlimeMutSlice_U32){ b, capacity }, cancel);
    uint32_t status = n > 64 ? 1 : capacity < n ? 4 : 0;
    uint32_t written = 0, released = 0;
    if (!status) {
        for (unsigned i = 0; i < n; ++i) {
            ++released;
            if (i == cancel) { status = 2; break; }
            if (i == invalid) { status = 3; break; }
            ++written;
        }
    }
    CHECK(old.status == status && port.status == status);
    CHECK(old.released == released && port.released == released);
    CHECK(old.written == written && port.written == written);
    for (unsigned i = 0; i < 65; ++i) {
        uint32_t expected = i < written ? orders[i] * 125 : UINT32_MAX;
        CHECK(a[i] == expected && b[i] == expected);
    }
    return 0;
}

static int run(void) {
    uint32_t edge[] = { 10000, 10001, UINT32_MAX };
    uint32_t a[] = { 0, 1, 2 }, b[] = { 0, 1, 2 };
    bridge_orders_BatchReport old = blood_quote(edge, 3, a, 3, UINT32_MAX);
    CHECK(!blood_last_trap_code());
    BatchReport port = quote_batch((SlimeSlice_U32){ edge, 3 },
                                   (SlimeMutSlice_U32){ b, 3 }, UINT32_MAX);
    CHECK(old.status == 3 && port.status == 3);
    CHECK(old.written == 1 && port.written == 1);
    CHECK(old.released == 2 && port.released == 2);
    CHECK(a[0] == 1250000 && b[0] == a[0]);
    CHECK(a[1] == 1 && b[1] == 1 && a[2] == 2 && b[2] == 2);
    for (unsigned n = 0; n <= 65; ++n) {
        CHECK(!replay(n, n, UINT32_MAX, UINT32_MAX));
        if (n) CHECK(!replay(n, n - 1, UINT32_MAX, UINT32_MAX));
        for (unsigned stop = 0; stop < n; ++stop) {
            CHECK(!replay(n, n, stop, UINT32_MAX));
            CHECK(!replay(n, n, UINT32_MAX, stop));
            CHECK(!replay(n, n, stop, stop));
        }
    }
    return 0;
}

int main(void) {
    if (blood_thread_enter()) return 2;
    int result = run();
    blood_thread_leave();
    if (!result) puts("all batch sizes 0..65 and stop positions matched");
    return result;
}
