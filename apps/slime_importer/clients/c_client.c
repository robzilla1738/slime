/* Real C11 consumer fixture verifying shared Section 6 order_policy ABI. */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>

extern uint32_t order_policy_decide_code(uint64_t id, int64_t cents, uint8_t has_existing, int64_t existing_cents);
extern int64_t order_policy_diff_cents(uint64_t id, int64_t cents, uint8_t has_existing, int64_t existing_cents);

int main(void) {
    /* ID 70: new 500 -> Insert (1), delta 0 */
    assert(order_policy_decide_code(70u, 500, 0, 0) == 1u);
    assert(order_policy_diff_cents(70u, 500, 0, 0) == 0);
    /* ID 71: existing 1250, incoming 1275 -> ReviewConflict (4), delta -25 */
    assert(order_policy_decide_code(71u, 1275, 1, 1250) == 4u);
    assert(order_policy_diff_cents(71u, 1275, 1, 1250) == -25);
    /* ID 72: existing 900, incoming 900 -> Unchanged (2), delta 0 */
    assert(order_policy_decide_code(72u, 900, 1, 900) == 2u);
    assert(order_policy_diff_cents(72u, 900, 1, 900) == 0);
    /* ID 73: new -50 -> RejectNegative (3), delta 0 */
    assert(order_policy_decide_code(73u, -50, 0, 0) == 3u);
    assert(order_policy_diff_cents(73u, -50, 0, 0) == 0);
    puts("order_policy C11 client: ok");
    return 0;
}
