/* Exercise every cancellation/invalid-order ordering at full admission. */
#include "blood_orders.h"
#include "orders.h"
#include <stdio.h>
#include <stdlib.h>

enum { LIMIT = 64, TAIL = 3 };

static void check_batch(uint32_t bad, uint32_t stop) {
    uint32_t a[LIMIT], b[LIMIT], order[LIMIT];
    uint32_t x[LIMIT + TAIL], y[LIMIT + TAIL];
    for (uint32_t i = 0; i < LIMIT; ++i) {
        order[i] = (i == bad) ? UINT32_MAX : 10000u - i;
        a[i] = b[i] = order[i];
    }
    for (uint32_t i = 0; i < LIMIT + TAIL; ++i)
        x[i] = y[i] = UINT32_MAX - i;

    bridge_orders_BatchReport original = blood_quote(a, LIMIT, x, LIMIT + TAIL, stop);
    BatchReport port = quote_batch((SlimeSlice_U32){b, LIMIT},
                                   (SlimeMutSlice_U32){y, LIMIT + TAIL}, stop);
    uint32_t before = stop < bad ? stop : bad;
    uint32_t reason = before == LIMIT ? 0u : stop <= bad ? 2u : 3u;
    uint32_t releases = before + (before < LIMIT);
    if (blood_last_trap_code() || original.written != before || port.written != before ||
        original.status != reason || port.status != reason ||
        original.released != releases || port.released != releases)
        abort();
    for (uint32_t i = 0; i < LIMIT + TAIL; ++i) {
        uint32_t expected = i < before ? 125u * order[i] : UINT32_MAX - i;
        if (x[i] != expected || y[i] != expected)
            abort();
        if (i < LIMIT && (a[i] != order[i] || b[i] != order[i]))
            abort();
    }
}

int main(void) {
    if (blood_thread_enter() != 0)
        return 1;
    for (uint32_t bad = 0; bad <= LIMIT; ++bad)
        for (uint32_t stop = 0; stop <= LIMIT; ++stop)
            check_batch(bad, stop);
    blood_thread_leave();
    puts("4225 full batches matched order, cancellation priority and cleanup");
    return 0;
}
