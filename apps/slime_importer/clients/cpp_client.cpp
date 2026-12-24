// Real C++17 consumer fixture verifying shared Section 6 order_policy ABI.
#include <cassert>
#include <cstdint>
#include <cstdio>

extern "C" {
uint32_t order_policy_decide_code(uint64_t id, int64_t cents, uint8_t has_existing, int64_t existing_cents);
int64_t order_policy_diff_cents(uint64_t id, int64_t cents, uint8_t has_existing, int64_t existing_cents);
}

int main() {
    assert(order_policy_decide_code(70u, 500, 0, 0) == 1u);
    assert(order_policy_decide_code(71u, 1275, 1, 1250) == 4u);
    assert(order_policy_diff_cents(71u, 1275, 1, 1250) == -25);
    assert(order_policy_decide_code(72u, 900, 1, 900) == 2u);
    assert(order_policy_decide_code(73u, -50, 0, 0) == 3u);
    std::puts("order_policy C++17 client: ok");
    return 0;
}
